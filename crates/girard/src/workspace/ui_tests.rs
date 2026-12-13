use super::Workspace;
use crate::{assets::Assets, design};
use gpui_kit::component::{Theme, ThemeMode, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, ParentElement as _, px, size,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

/// The open menus' rows labelled `label`. A Custom row keeps its submenu's
/// menu registered, so rows are looked up across every menu.
fn menu_rows(window: &mut gpui_kit::Window, label: &str) -> Vec<gpui_kit::test::ElementSnapshot> {
    (0..64usize)
        .flat_map(|ix| window.find_all(ix))
        .filter(|row| {
            row.label() == Some(label) && row.path().iter().any(|id| *id == "popup-menu".into())
        })
        .collect()
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/effort-ui-test"]
fn effort_ui_preview() {
    use crate::{kanban::Ticket, session::Session, store, ticket_dialog::TicketDialog};
    use agent_core::HarnessKind;
    use gpui_kit::Styled as _;
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/effort-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Effort preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (width, height) in [(1240., 820.), (760., 600.)] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                design::init(cx);
                Theme::change(mode, None, cx);
            });
            let mut workspace = None;
            let handle = cx
                .open_window(size(px(width), px(height)), |window, cx| {
                    let view = cx.new(|cx| Workspace::new(window, cx));
                    view.update(cx, |w, cx| {
                        w.hub.update(cx, |h, _| h.seed_effort_preview());
                        let mut record = store::SessionRecord::new(
                            &project,
                            store::AgentSetup {
                                agent: None,
                                harness: HarnessKind::Codex,
                                provider: providers::CHATGPT_ID.into(),
                                model: Some("effort-model".into()),
                                mode: "auto".into(),
                                effort: None,
                            },
                        );
                        record.project_orchestrator = true;
                        record.title = "Model effort".into();
                        let mut ticket = Ticket::new(
                            &project,
                            "Effort ticket".into(),
                            "Prompt".into(),
                            store::AgentSetup::default(),
                        );
                        ticket.session_id = record.id.clone();
                        ticket.save().unwrap();
                        w.workflow.tickets.push(ticket);
                        let session = cx.new(|cx| Session::new(record, cx));
                        w._subscriptions
                            .extend(Workspace::watch_session(&session, window, cx));
                        w.sessions.push(session.clone());
                        w.active = Some(session);
                        w.settings.active_board = None;
                        cx.notify();
                    });
                    workspace = Some(view.clone());
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let workspace = workspace.unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                // The default effort adds nothing to the setup chip.
                assert_eq!(
                    window.find("agent-picker").label(),
                    Some("Codex · Reasoning model")
                );
                window.click("agent-picker", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("composer-menu-{appearance}-{width}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                // The pointer may already rest on a row: step to High, then pick it.
                assert_eq!(menu_rows(window, "High").len(), 1);
                for _ in 0..8 {
                    if menu_rows(window, "High")[0].selected() == Some(true) {
                        break;
                    }
                    window.press("up", cx);
                    window.render_frame(cx);
                }
                assert_eq!(menu_rows(window, "High")[0].selected(), Some(true));
                window.press("enter", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    assert_eq!(
                        w.active
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .record
                            .setup
                            .effort
                            .as_deref(),
                        Some("high")
                    );
                    let id = &w.active.as_ref().unwrap().read(cx).record.id;
                    assert_eq!(
                        w.workflow
                            .tickets
                            .iter()
                            .find(|t| &t.session_id == id)
                            .unwrap()
                            .setup
                            .effort
                            .as_deref(),
                        Some("high")
                    );
                    assert_eq!(
                        crate::kanban::load()
                            .unwrap()
                            .tickets
                            .iter()
                            .find(|t| &t.session_id == id)
                            .unwrap()
                            .setup
                            .effort
                            .as_deref(),
                        Some("high")
                    );
                    assert!(w.defaults(cx).effort.is_none());
                });
                window.render_frame(cx);
                assert_eq!(
                    window.find("agent-picker").label(),
                    Some("Codex · Reasoning model · High")
                );
                // The mode switch sets the session's mode; Plan tints the box.
                window.click(("mode", 1usize), cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                workspace.update(cx, |w, cx| {
                    let setup = &w.active.as_ref().unwrap().read(cx).record.setup;
                    let modes = crate::harnesses::modes_for(setup.harness, &[]);
                    assert_eq!(setup.mode, modes[1].id);
                    // Planning a ticket keeps plan mode: the switch is off.
                    w.active.as_ref().unwrap().update(cx, |s, _| {
                        s.record.ticket = Some(crate::session::TicketPhase::Planning)
                    });
                });
                window.render_frame(cx);
                assert_eq!(window.find(("mode", 0usize)).disabled(), Some(true));
                workspace.update(cx, |w, cx| {
                    w.active
                        .as_ref()
                        .unwrap()
                        .update(cx, |s, _| s.record.ticket = None);
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("composer-{appearance}-{width}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let ticket = Ticket::new(
                        &project,
                        "Configure model effort".into(),
                        "Plan and implement this ticket.".into(),
                        store::AgentSetup {
                            agent: None,
                            harness: HarnessKind::Codex,
                            provider: providers::CHATGPT_ID.into(),
                            model: Some("effort-model".into()),
                            mode: "auto".into(),
                            effort: Some("high".into()),
                        },
                    );
                    let view =
                        cx.new(|cx| TicketDialog::new(ticket, false, w.hub.clone(), window, cx));
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog.title("New ticket").w(px(640.)).child(view.clone())
                    });
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(window.find("ticket-effort").label(), Some("Effort: High"));
                window.click("ticket-effort", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("ticket-menu-{appearance}-{width}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                let mut menu = window.within("popup-menu");
                assert_eq!(menu.find(0usize).label(), Some("Default"));
                menu.click(0usize, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert_eq!(
                    window.find("ticket-effort").label(),
                    Some("Effort: Default")
                );
                window.close_dialog(cx);
                workspace.update(cx, |w, cx| {
                    w.apply_model(
                        super::ModelKey {
                            provider: providers::CHATGPT_ID.into(),
                            model: "basic-model".into(),
                        },
                        cx,
                    );
                    assert!(
                        w.active
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .record
                            .setup
                            .effort
                            .is_none()
                    );
                });
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                // A model without efforts: the chip's menu has no Effort rows.
                window.click("agent-picker", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                assert!(menu_rows(window, "Default").is_empty());
                window.press("escape", cx);
            })
            .unwrap();
            // A ticket dialog dragged taller: the document fills it and the
            // buttons stay at the bottom.
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let ticket = Ticket::new(
                        &project,
                        "Resized ticket".into(),
                        "The document grows with the dialog.".into(),
                        store::AgentSetup {
                            harness: HarnessKind::Codex,
                            mode: "auto".into(),
                            ..Default::default()
                        },
                    );
                    let view =
                        cx.new(|cx| TicketDialog::new(ticket, false, w.hub.clone(), window, cx));
                    window.open_dialog(cx, move |dialog, _, _| {
                        dialog
                            .title("New ticket")
                            .w(px(640.))
                            .h(px(height - 80.))
                            .child(view.clone())
                    });
                });
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("ticket-tall-{appearance}-{width}.png")))
                .unwrap();
        }
    }
}

/// The sidebar with a project, the footer's appearance toggle, and
/// Settings' General and Shortcuts tabs, at two sizes in both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/workspace-ui-test"]
fn workspace_ui_preview() {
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
        session.project_orchestrator = ix == 0;
        crate::store::save_session(&session).unwrap();
    }
    project.orchestrator_session_id = Some("preview-project-session-0".into());
    crate::store::save_projects(std::slice::from_ref(&project)).unwrap();
    let settings = crate::store::Settings {
        active_session: Some("preview-project-session-1".into()),
        ..Default::default()
    };
    crate::store::save_settings(&settings).unwrap();
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/workspace-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (width, height) in [(1240., 820.), (760., 480.)] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                design::init(cx);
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
            let workspace = workspace.unwrap();
            cx.run_until_parked();
            cx.advance_clock(Duration::from_secs(4));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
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
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("workspace-{appearance}-{width}.png")))
                .unwrap();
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
                                .child(dialog.clone())
                        });
                        settings
                    });
                    window.render_frame(cx);
                    settings
                })
                .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("general-{appearance}-{width}.png")))
                .unwrap();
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
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("appearance-{appearance}-{width}.png")))
                .unwrap();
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
                            .child(dialog.clone())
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
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("{name}-{appearance}-{width}.png")))
                    .unwrap();
            }
            cx.update_window(handle.into(), |_, window, cx| window.close_dialog(cx))
                .unwrap();
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/girard-tools-ui-test"]
fn girard_tools_ui_preview() {
    use crate::{girard_tools, settings_dialog::SettingsDialog, store};
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/girard-tools-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            girard_tools::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(1100.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let settings = cx
            .update_window(handle.into(), |_, window, cx| {
                let dialog = workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                });
                dialog.update(cx, |s, _| s.preview_girard_tools(&[0]));
                let shown = dialog.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Settings")
                        .w(design::layout_px(crate::settings_dialog::WIDTH))
                        .child(shown.clone())
                });
                dialog
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // A tool's switch turns off only that tool.
            window.click("tool-send_message", cx);
            assert!(!girard_tools::enabled("send_message", cx));
            assert!(girard_tools::any_enabled(cx));
            // The group switch turns off its tools without collapsing it.
            window.click(("tool-group", 0usize), cx);
            assert!(!girard_tools::enabled("intercom", cx));
            assert!(settings.read(cx).tools_open_contains(0));
            // The other groups' tools stay on.
            assert!(girard_tools::any_enabled(cx));
            window.click(("tool-group", 1usize), cx);
            window.click(("tool-group", 2usize), cx);
            // Like the groups below the fold.
            assert!(girard_tools::any_enabled(cx));
            let below = ["search", "skills", "wakeups", "mcp"];
            for id in below {
                girard_tools::set_enabled(id, false, window, cx);
            }
            assert!(!girard_tools::any_enabled(cx));
            for id in below {
                girard_tools::set_enabled(id, true, window, cx);
            }
            window.click(("tool-group", 2usize), cx);
            window.click(("tool-group", 1usize), cx);
            assert!(girard_tools::enabled("tickets", cx));
            assert!(girard_tools::enabled("canvas", cx));
            assert!(girard_tools::enabled("mcp", cx));
            window.render_frame(cx);
        })
        .unwrap();
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("girard-tools-{appearance}.png")))
            .unwrap();
        let saved = std::fs::read_to_string(store::data_dir().join("girard_tools.json")).unwrap();
        assert!(saved.contains("intercom") && saved.contains("send_message"));
        // The Web Search group picks the provider; Serper asks for its key.
        let search = crate::local_server::TOOL_GROUPS
            .iter()
            .position(|g| g.id == crate::local_server::SEARCH_GROUP)
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| {
                s.preview_girard_tools(&[search]);
                cx.notify();
            });
            window.render_frame(cx);
        })
        .unwrap();
        // The group opens with an animation; scroll its options into view.
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                ("tool-group", search),
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-400.))),
                cx,
            );
            window.render_frame(cx);
            window.click("serper", cx);
            assert_eq!(
                crate::search_tool::provider(cx),
                web_search::Provider::Serper
            );
            window.render_frame(cx);
        })
        .unwrap();
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("web-search-{appearance}.png")))
            .unwrap();
        let saved = std::fs::read_to_string(store::data_dir().join("web_search.json")).unwrap();
        assert!(saved.contains("serper"), "{saved}");
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("duckduckgo", cx);
            assert_eq!(
                crate::search_tool::provider(cx),
                web_search::Provider::DuckDuckGo
            );
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| {
                s.preview_girard_tools(&[0, search]);
                cx.notify();
            });
            window.scroll(
                ("tool-group", search),
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(2000.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(("tool-group", 0usize), cx);
            window.render_frame(cx);
            window.click("tool-send_message", cx);
            assert!(girard_tools::enabled("send_message", cx));
            assert!(girard_tools::enabled("intercom", cx));
        })
        .unwrap();
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/agents-ui-test"]
fn agents_ui_preview() {
    use crate::{agents, settings_dialog::SettingsDialog, skills, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/agents-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    skills::save("release-notes", "Write release notes", "Do it").unwrap();
    skills::save("triage", "Triage issues", "Do it").unwrap();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect x="6" y="6" width="52" height="52" rx="14" fill="#2f6fde"/><circle cx="32" cy="32" r="12" fill="#fff"/></svg>"##;
    let config = agents::AgentConfig {
        name: "Code Reviewer".into(),
        harness: agent_core::HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: "gpt-5".into(),
        effort: Some("high".into()),
        girard_tools: Some(["list_sessions".to_string(), "browser".to_string()].into()),
        mcp_servers: None,
        skills: Some(["triage".to_string()].into()),
        sandbox: None,
    };
    let icon = agents::Icon::from_bytes(svg.as_bytes().to_vec()).unwrap();
    let id = agents::create(config, Some(icon)).unwrap();
    let plain = agents::AgentConfig {
        name: "Planner".into(),
        harness: agent_core::HarnessKind::ClaudeCode,
        provider: "claude".into(),
        model: "opus".into(),
        effort: None,
        girard_tools: None,
        mcp_servers: None,
        skills: None,
        sandbox: None,
    };
    agents::create(plain, None).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            crate::girard_tools::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(900.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let dialog = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                })
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let dialog = dialog.clone();
            dialog.update(cx, |s, _| s.preview_agents());
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .child(dialog.clone())
            });
        })
        .unwrap();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..4 {
                cx.advance_clock(Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("review-agent").label(), Some("Not set"));
            crate::code_review::set(Some(id.clone()), window, cx);
            window.render_frame(cx);
            assert_eq!(window.find("review-agent").label(), Some("Code Reviewer"));
        })
        .unwrap();
        shoot(&mut cx, "agents");
        let edit = gpui_kit::SharedString::from(format!("agent-edit-{id}"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
            // An access list is one line until it's opened.
            assert!(window.try_find("agent-all-skills").is_none());
            window.click("agent-access-skills", cx);
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "agent-form");
        // A changed agent keeps the editor until it's saved or reverted.
        let agents_view = cx.update(|cx| dialog.read(cx).agents());
        cx.update_window(handle.into(), |_, window, cx| {
            agents_view.update(cx, |a, cx| {
                a.rename("Reviewer", window, cx);
                let other = agents::load().into_iter().find(|a| a.id != id).unwrap().id;
                a.try_select(&other, window, cx);
                assert_eq!(a.selected(), Some(Some(id.clone())));
                assert!(a.form_error().unwrap().contains("Save or revert"));
                a.rename("Code Reviewer", window, cx);
            });
            window.render_frame(cx);
            // Turning skills back to "All" and saving clears that list.
            window.click("agent-all-skills", cx);
            window.render_frame(cx);
            window.click("agent-save", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update(|cx| assert_eq!(agents_view.read(cx).selected(), Some(Some(id.clone()))));
        cx.run_until_parked();
        let saved = agents::load().into_iter().find(|a| a.id == id).unwrap();
        let saved = saved.config.unwrap();
        assert_eq!(saved.skills, None);
        assert_eq!(saved.name, "Code Reviewer");
        assert!(
            saved
                .girard_tools
                .as_ref()
                .unwrap()
                .contains("list_sessions")
        );
        // Restore the fixture for the next appearance.
        let mut restored = saved.clone();
        restored.skills = Some(["triage".to_string()].into());
        agents::update(&id, restored, agents::IconChange::Keep).unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            crate::code_review::set(None, window, cx)
        })
        .unwrap();
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/skills-ui-test"]
fn skills_ui_preview() {
    use crate::{git::git, settings_dialog::SettingsDialog, skills, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/skills-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    skills::save(
        "release-notes",
        "Write release notes from merged work",
        "Do it",
    )
    .unwrap();
    skills::save("triage", "Triage new issues", "Do it").unwrap();
    let files = std::collections::BTreeMap::from([
        (
            "scripts/changelog.sh".to_string(),
            Some("git log".to_string()),
        ),
        ("template.md".to_string(), Some("# Release".to_string())),
    ]);
    skills::save_files("release-notes", &files).unwrap();
    skills::set_enabled("triage", false).unwrap();
    // A local remote, and the skills folder as a repository with an identity.
    let remote = temp.path().join("skills.git");
    git(
        temp.path(),
        &[
            "init",
            "--bare",
            "--initial-branch=main",
            remote.to_str().unwrap(),
        ],
    )
    .unwrap();
    std::fs::create_dir_all(skills::dir()).unwrap();
    git(&skills::dir(), &["init", "--initial-branch=main"]).unwrap();
    git(&skills::dir(), &["config", "user.name", "Skills Preview"]).unwrap();
    git(
        &skills::dir(),
        &["config", "user.email", "skills@example.invalid"],
    )
    .unwrap();
    // The conflict chat, listed under Automations.
    let folder = store::ProjectRecord::new("Skills sync".into(), skills::dir());
    let mut chat = store::SessionRecord::new(&folder, store::AgentSetup::default());
    chat.project_id = None;
    chat.skills_sync = true;
    chat.title = "Skills sync".into();
    store::save_session(&chat).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            crate::girard_tools::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(900.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..4 {
                cx.advance_clock(Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        shoot(&mut cx, "sidebar");
        let hub = cx.update(skills::hub);
        if appearance == "light" {
            let url = remote.to_string_lossy().into_owned();
            let task = cx.update(|cx| hub.update(cx, |h, cx| h.connect(url, cx)));
            let mut task = Some(task);
            cx.update(|cx| {
                let task = task.take().unwrap();
                cx.spawn(async move |_| task.await.unwrap()).detach();
            });
        }
        // Git runs on background threads; wait for the sync to settle.
        for _ in 0..200 {
            cx.advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            if cx.update(|cx| hub.read(cx).remote().is_some() && !hub.read(cx).syncing()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(cx.update(|cx| hub.read(cx).status().to_string()), "Synced");
        let dialog = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                })
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let dialog = dialog.clone();
            dialog.update(cx, |s, _| s.preview_skills());
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .child(dialog.clone())
            });
        })
        .unwrap();
        shoot(&mut cx, "skills");
        // The first skill opens in the editor. Changes keep it there until
        // they are saved or reverted.
        let skills_view = cx.update(|cx| dialog.read(cx).skills());
        cx.update(|cx| {
            assert_eq!(
                skills_view.read(cx).selected(),
                Some(Some("release-notes".to_string()))
            )
        });
        cx.update_window(handle.into(), |_, window, cx| {
            skills_view.update(cx, |s, cx| {
                s.type_description("Draft release notes from merged pull requests", window, cx);
                s.try_select(Some("triage"), window, cx);
                assert_eq!(s.selected(), Some(Some("release-notes".to_string())));
                assert!(s.form_error().unwrap().contains("Save or revert"));
            });
        })
        .unwrap();
        shoot(&mut cx, "skills-unsaved");
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("skill-revert", cx);
            skills_view.update(cx, |s, cx| s.try_select(Some("triage"), window, cx));
            assert_eq!(
                skills_view.read(cx).selected(),
                Some(Some("triage".to_string()))
            );
        })
        .unwrap();
    }
    // The connected folder pushed its skills, supporting files included.
    let check = temp.path().join("check");
    git(
        temp.path(),
        &["clone", remote.to_str().unwrap(), check.to_str().unwrap()],
    )
    .unwrap();
    assert!(check.join("release-notes/scripts/changelog.sh").is_file());
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/agents-ui-test"]
fn agent_composer_preview() {
    use crate::{agents, session::Session, store};
    use agent_core::HarnessKind;
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/agents-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Agents preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect x="6" y="6" width="52" height="52" rx="14" fill="#2f6fde"/><circle cx="32" cy="32" r="12" fill="#fff"/></svg>"##;
    let reviewer = agents::create(
        agents::AgentConfig {
            name: "Code Reviewer".into(),
            harness: HarnessKind::Codex,
            provider: providers::CHATGPT_ID.into(),
            model: "effort-model".into(),
            effort: Some("high".into()),
            girard_tools: Some(["list_sessions".to_string()].into()),
            mcp_servers: Some(Default::default()),
            skills: None,
            sandbox: None,
        },
        Some(agents::Icon::from_bytes(svg.as_bytes().to_vec()).unwrap()),
    )
    .unwrap();
    agents::create(
        agents::AgentConfig {
            name: "Planner".into(),
            harness: HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: "opus".into(),
            effort: None,
            girard_tools: None,
            mcp_servers: None,
            skills: None,
            sandbox: None,
        },
        None,
    )
    .unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(700.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    w.hub.update(cx, |h, _| h.seed_effort_preview());
                    let mut record = store::SessionRecord::new(
                        &project,
                        store::AgentSetup {
                            agent: None,
                            harness: HarnessKind::Codex,
                            provider: providers::CHATGPT_ID.into(),
                            model: Some("basic-model".into()),
                            mode: "auto".into(),
                            effort: None,
                        },
                    );
                    record.title = "Review the parser".into();
                    let session = cx.new(|cx| Session::new(record, cx));
                    w._subscriptions
                        .extend(Workspace::watch_session(&session, window, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    cx.notify();
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..20 {
                cx.advance_clock(Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            // Without an agent, the picker shows the custom model.
            assert_eq!(
                window.find("agent-picker").label(),
                Some("Codex · Basic model")
            );
            // The icon survives the start-up migrations.
            let icon = agents::hub(cx)
                .read(cx)
                .get(&reviewer)
                .unwrap()
                .icon
                .clone();
            assert!(icon.is_some_and(|p| p.is_file()));
            window.click("agent-picker", cx);
            window.render_frame(cx);
            // The agents by name, a separator, then Custom, which opens
            // Provider ▸ Model ▸ Harness.
            window.within("popup-menu").hover(3usize, cx);
            window.render_frame(cx);
            for _ in 0..3 {
                window.press("right", cx);
            }
        })
        .unwrap();
        shoot(&mut cx, "composer-agent-menu");
        cx.update_window(handle.into(), |_, window, cx| {
            // Back to Custom, then up past Planner to the first agent.
            for key in ["left", "left", "left", "up", "up", "enter"] {
                window.press(key, cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let setup = w.active.as_ref().unwrap().read(cx).record.setup.clone();
                assert_eq!(setup.agent.as_deref(), Some(reviewer.as_str()));
                assert_eq!(setup.model.as_deref(), Some("effort-model"));
                assert_eq!(setup.effort.as_deref(), Some("high"));
            });
            window.render_frame(cx);
            assert_eq!(
                window.find("agent-picker").label(),
                Some("Code Reviewer · High")
            );
            // The agent locks the effort: the chip's Effort rows are disabled.
            window.click("agent-picker", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(menu_rows(window, "High").len(), 1);
            // The section says why its rows can't be picked.
            assert_eq!(
                menu_rows(window, "Effort · Set by agent “Code Reviewer”").len(),
                1
            );
            window.press("escape", cx);
        })
        .unwrap();
        cx.run_until_parked();
        shoot(&mut cx, "composer-agent");
        // A deleted agent stops the session from starting until another is picked.
        cx.update_window(handle.into(), |_, _, cx| {
            agents::change(cx, || agents::delete(&reviewer)).unwrap();
            workspace.update(cx, |w, cx| {
                let session = w.active.clone().unwrap();
                let error = w.spawn_context(&session, cx).err().unwrap();
                assert!(error.contains("no longer exists"), "{error}");
                w.apply_agent(None, cx);
                let error = w.spawn_context(&session, cx).err();
                assert!(!error.is_some_and(|e| e.contains("agent")));
            });
        })
        .unwrap();
        // Restore the fixture for the next appearance.
        let restored = agents::create(
            agents::AgentConfig {
                name: "Code Reviewer".into(),
                harness: HarnessKind::Codex,
                provider: providers::CHATGPT_ID.into(),
                model: "effort-model".into(),
                effort: Some("high".into()),
                girard_tools: Some(["list_sessions".to_string()].into()),
                mcp_servers: Some(Default::default()),
                skills: None,
                sandbox: None,
            },
            Some(agents::Icon::from_bytes(svg.as_bytes().to_vec()).unwrap()),
        )
        .unwrap();
        assert_eq!(restored, reviewer);
        // The next appearance starts without this run's session.
        store::flush_session_saves();
        std::fs::remove_dir_all(store::data_dir().join("sessions")).ok();
    }
}

#[test]
#[ignore = "requires Vulkan"]
fn started_sessions_switch_to_an_agent_of_another_harness() {
    use crate::{agents, session::Session, store};
    use agent_core::HarnessKind;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Switch".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let planner = agents::create(
        agents::AgentConfig {
            name: "Planner".into(),
            harness: HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: "opus".into(),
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
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1000.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(
                    &project,
                    store::AgentSetup {
                        harness: HarnessKind::Codex,
                        provider: providers::CHATGPT_ID.into(),
                        model: Some("basic-model".into()),
                        mode: "auto".into(),
                        ..Default::default()
                    },
                );
                record.harness_session_id = Some("codex-thread".into());
                record.items = crate::transcript::Transcript::from(vec![store::ChatItem::User {
                    text: "Hi".into(),
                    presentation: None,
                    attachments: Vec::new(),
                    at: None,
                }]);
                let session = cx.new(|cx| Session::new(record, cx));
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
            });
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = workspace.unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, _, cx| {
        workspace.update(cx, |w, cx| {
            w.apply_agent(Some(planner.clone()), cx);
            let r = &w.active.as_ref().unwrap().read(cx).record;
            assert_eq!(r.setup.agent.as_deref(), Some(planner.as_str()));
            assert_eq!(r.setup.harness, HarnessKind::ClaudeCode);
            assert_eq!(r.setup.model.as_deref(), Some("opus"));
            assert!(r.harness_session_id.is_none());
            assert!(r.handoff_pending);
        });
    })
    .unwrap();
    store::flush_session_saves();
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/mcp-card-ui-test"]
fn mcp_card_ui_preview() {
    use super::peer_mcp::PeerReply;
    use crate::{
        local_server::{McpCall, McpChange},
        mcp::McpKind,
        session::{Session, Status},
        store::{self, ChatItem, Decision},
    };
    use futures::FutureExt as _;
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/mcp-card-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("MCP preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1000.), px(760.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                let session = view.update(cx, |w, cx| {
                    let mut record =
                        store::SessionRecord::new(&project, store::AgentSetup::default());
                    record.project_orchestrator = true;
                    record.title = "Orchestrator".into();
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
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..6 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        let create = || McpCall::Create {
            id: None,
            change: McpChange {
                name: Some("GitHub".into()),
                kind: Some(McpKind::Stdio),
                command: Some("npx".into()),
                args: Some(vec![
                    "-y".into(),
                    "@modelcontextprotocol/server-github".into(),
                ]),
                secret_names: Some(vec!["GITHUB_PERSONAL_ACCESS_TOKEN".into()]),
                reason: Some("To read this repository's issues and pull requests.".into()),
                ..Default::default()
            },
        };
        let ask = |cx: &mut HeadlessAppContext| {
            let reply = cx
                .update_window(handle.into(), |_, _, cx| {
                    workspace.update(cx, |w, cx| w.mcp_call(&session, create(), false, cx))
                })
                .unwrap();
            let PeerReply::Later(answer) = reply else {
                panic!("an approval request answers later");
            };
            cx.run_until_parked();
            answer
        };
        let last = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let s = session.read(cx);
                (
                    s.status(),
                    s.record.items.len() - 1,
                    s.record.items.last().cloned(),
                )
            })
        };

        // The request waits for the user in a card, naming the secret.
        let mut answer = ask(&mut cx);
        let (status, ix, item) = last(&mut cx);
        assert_eq!(status, Status::NeedsInput);
        let Some(ChatItem::McpRequest {
            request, decision, ..
        }) = item
        else {
            panic!("expected an MCP request card");
        };
        assert_eq!(decision, Decision::Pending);
        assert_eq!(
            request["secrets"],
            serde_json::json!(["GITHUB_PERSONAL_ACCESS_TOKEN"])
        );
        assert_eq!(request["id"], "github");
        assert!((&mut answer).now_or_never().is_none());
        shot(&mut cx, "mcp-create");

        // Denying answers the agent and changes nothing.
        cx.update(|cx| session.update(cx, |s, cx| s.decide_mcp_request(ix, false, Vec::new(), cx)));
        cx.run_until_parked();
        let denied = (&mut answer).now_or_never().unwrap().unwrap();
        assert_eq!(denied["status"], "denied");
        assert!(cx.update(|cx| workspace.read(cx).mcp.read(cx).servers().is_empty()));
        assert_ne!(last(&mut cx).0, Status::NeedsInput);
        shot(&mut cx, "mcp-denied");

        // A call the harness gives up on cancels its card.
        drop(ask(&mut cx));
        cx.run_until_parked();
        let (status, _, item) = last(&mut cx);
        assert!(matches!(
            item,
            Some(ChatItem::McpRequest {
                decision: Decision::Cancelled,
                ..
            })
        ));
        assert_ne!(status, Status::NeedsInput);
        assert!(cx.update(|cx| workspace.read(cx).pending_mcp.is_empty()));
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/canvas-ui-test"]
fn canvas_ui_preview() {
    use super::canvas_panel::{MenuRow, add_menu_rows, tab_menu_rows};
    use crate::{canvas::CanvasTool, session::Session, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/canvas-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Canvas preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(820.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let mut record =
                        store::SessionRecord::new(&project, store::AgentSetup::default());
                    record.project_orchestrator = true;
                    record.title = "Orchestrator".into();
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_tabs.clear();
                    w.settings.canvas_open = false;
                    cx.notify();
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            // Headless windows draw only on request: render until the tab
            // indicator's spring settles.
            for _ in 0..10 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        let tabs = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                workspace
                    .read(cx)
                    .settings
                    .canvas_tabs
                    .get(&project.id)
                    .cloned()
                    .unwrap_or_default()
            })
        };
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-toggle", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.update(|cx| workspace.read(cx).settings.canvas_open));
        // The only toggle now ends the canvas's tab bar, after its add button.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let toggle = window.find("canvas-toggle").bounds();
            let add = window.find("canvas-add-tab").bounds();
            assert!(toggle.left() > add.right());
            assert!(toggle.right() > px(1240. - 24.));
            assert_eq!(toggle.top(), add.top());
        })
        .unwrap();
        shot(&mut cx, "empty");

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-empty-Diff", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-add-tab", cx);
        })
        .unwrap();
        shot(&mut cx, "menu");
        cx.update_window(handle.into(), |_, window, cx| {
            let browser = CanvasTool::ALL
                .iter()
                .position(|tool| *tool == CanvasTool::Browser)
                .unwrap();
            window.within("popup-menu").click(browser, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let state = tabs(&mut cx);
        assert_eq!(
            state.tabs.iter().map(|t| t.tool).collect::<Vec<_>>(),
            [CanvasTool::Diff, CanvasTool::Browser]
        );
        assert_eq!(state.active_tab().unwrap().tool, CanvasTool::Browser);
        shot(&mut cx, "tabs");

        let browser = state.tabs[1].id.clone();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(
                gpui_kit::ElementId::Name(format!("canvas-close-{browser}").into()),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        let state = tabs(&mut cx);
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_tab().unwrap().tool, CanvasTool::Diff);
        shot(&mut cx, "closed");

        // A tab's own menu: right-click on it, beside its ×.
        let on_tab = |cx: &mut HeadlessAppContext, tab: &str| {
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                let close = window
                    .find(gpui_kit::ElementId::Name(
                        format!("canvas-close-{tab}").into(),
                    ))
                    .bounds();
                gpui_kit::point(close.left() - px(24.), close.center().y)
            })
            .unwrap()
        };
        // Presses `button` at `down` and lets go at `up`.
        let press_between = |cx: &mut HeadlessAppContext,
                             down: gpui_kit::Point<gpui_kit::Pixels>,
                             up: gpui_kit::Point<gpui_kit::Pixels>,
                             button: gpui_kit::MouseButton| {
            cx.update_window(handle.into(), |_, window, cx| {
                let modifiers = gpui_kit::Modifiers::default();
                for input in [
                    gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                        position: down,
                        pressed_button: None,
                        modifiers,
                    }),
                    gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                        button,
                        position: down,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    }),
                    gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                        position: up,
                        pressed_button: Some(button),
                        modifiers,
                    }),
                    gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                        button,
                        position: up,
                        modifiers,
                        click_count: 1,
                    }),
                ] {
                    window.dispatch_event(input, cx);
                }
            })
            .unwrap();
            cx.run_until_parked();
        };
        let press = |cx: &mut HeadlessAppContext, tab: &str, button: gpui_kit::MouseButton| {
            let at = on_tab(cx, tab);
            press_between(cx, at, at, button);
        };
        // Clicks `row` of the open menu, whose rows are `rows`.
        let choose = |cx: &mut HeadlessAppContext, rows: Vec<MenuRow>, row: MenuRow| {
            let ix = rows.iter().position(|r| *r == row).unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.within("popup-menu").click(ix, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        let tab_menu = |cx: &mut HeadlessAppContext, tab: &str, row: MenuRow| {
            let rows = tab_menu_rows(tabs(cx).tabs.iter().find(|t| t.id == tab).unwrap());
            press(cx, tab, gpui_kit::MouseButton::Right);
            choose(cx, rows, row);
        };
        let reopen = |cx: &mut HeadlessAppContext| {
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click("canvas-add-tab", cx);
            })
            .unwrap();
            cx.run_until_parked();
            choose(cx, add_menu_rows(&CanvasTool::ALL), MenuRow::Reopen);
        };

        let diff = state.tabs[0].id.clone();
        press(&mut cx, &diff, gpui_kit::MouseButton::Right);
        shot(&mut cx, "tab-menu");
        assert_eq!(tabs(&mut cx).tabs.len(), 1, "the menu opens without acting");
        choose(&mut cx, tab_menu_rows(&state.tabs[0]), MenuRow::Duplicate);
        let state = tabs(&mut cx);
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.tabs[0].id, diff);
        assert_eq!(state.tabs[1].tool, CanvasTool::Diff);
        assert_eq!(state.tabs[1].path, state.tabs[0].path);
        assert_eq!(state.active_tab().unwrap().id, state.tabs[1].id);

        tab_menu(&mut cx, &diff, MenuRow::CloseOthers);
        let state = tabs(&mut cx);
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_tab().unwrap().id, diff);

        // The copy closed last, so it reopens first, where it stood.
        reopen(&mut cx);
        let state = tabs(&mut cx);
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.tabs[0].id, diff);
        assert_eq!(state.tabs[1].tool, CanvasTool::Diff);
        let copy = state.tabs[1].id.clone();

        // A middle press that starts elsewhere doesn't close the tab it ends
        // on; one on the tab does.
        let elsewhere = cx
            .update_window(handle.into(), |_, window, _| {
                window.find("canvas-add-tab").bounds().center()
            })
            .unwrap();
        let at = on_tab(&mut cx, &copy);
        press_between(&mut cx, elsewhere, at, gpui_kit::MouseButton::Middle);
        assert_eq!(tabs(&mut cx).tabs.len(), 2, "dragged in, not clicked");
        press(&mut cx, &copy, gpui_kit::MouseButton::Middle);
        assert_eq!(tabs(&mut cx).tabs.len(), 1, "a middle-click closes a tab");

        tab_menu(&mut cx, &diff, MenuRow::CloseAll);
        assert!(tabs(&mut cx).tabs.is_empty());
        shot(&mut cx, "closed-all");
        reopen(&mut cx);
        let state = tabs(&mut cx);
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.tabs[0].tool, CanvasTool::Diff);

        cx.update(|cx| {
            workspace.update(cx, |w, cx| w.open_board(&project.id, cx));
        });
        shot(&mut cx, "board");
        assert_eq!(tabs(&mut cx).tabs.len(), 1);

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-toggle", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(!cx.update(|cx| workspace.read(cx).settings.canvas_open));
        // Back in the board header to show it again.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("canvas-add-tab").is_none());
            assert!(window.try_find("canvas-toggle").is_some());
        })
        .unwrap();
        shot(&mut cx, "hidden");
    }
}

/// A terminal tab running the user's shell, in both appearances. Typed keys
/// reach the shell, including Ctrl chords Girard otherwise binds.
#[test]
#[ignore = "requires Vulkan; starts a shell and writes screenshots under target/terminal-test"]
fn terminal_preview() {
    use crate::{canvas::CanvasTool, session::Session, store};
    use gpui_kit::{Keystroke, Modifiers};
    use std::{cell::Cell, rc::Rc};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/terminal-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    let project = store::ProjectRecord::new("Terminal preview".into(), checkout.clone());
    // A plain shell, not the user's prompt setup. SAFETY: this ignored test
    // runs alone, before any shell thread starts.
    unsafe { std::env::set_var("SHELL", "/bin/sh") };
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        let sidebar_toggled = Rc::new(Cell::new(false));
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
            cx.bind_keys([crate::key_binding(
                cx,
                crate::TOGGLE_SIDEBAR_KEY,
                crate::ToggleSidebar,
                None,
            )]);
            crate::canvas::terminal::init(cx, &[crate::TOGGLE_SIDEBAR_KEY]);
            let toggled = sidebar_toggled.clone();
            cx.on_action(move |_: &crate::ToggleSidebar, _| toggled.set(true));
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(820.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let mut record =
                        store::SessionRecord::new(&project, store::AgentSetup::default());
                    record.project_orchestrator = true;
                    record.title = "Orchestrator".into();
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_tabs.clear();
                    w.settings.canvas_open = true;
                    w.settings.canvas_width = Some(620.);
                    cx.notify();
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        // The shell runs on real threads: give it wall-clock time.
        let settle = |cx: &mut HeadlessAppContext, rounds: usize| {
            for _ in 0..rounds {
                std::thread::sleep(Duration::from_millis(100));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
        };
        let type_keys = |cx: &mut HeadlessAppContext, keys: &[(&str, Option<&str>, bool)]| {
            cx.update_window(handle.into(), |_, window, cx| {
                for (key, key_char, control) in keys {
                    window.dispatch_keystroke(
                        Keystroke {
                            modifiers: Modifiers {
                                control: *control,
                                ..Default::default()
                            },
                            key: (*key).into(),
                            key_char: key_char.map(Into::into),
                        },
                        cx,
                    );
                }
            })
            .unwrap();
        };
        let screen = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                let terminal = w.terminals.values().next().expect("a terminal is open");
                terminal.view.read(cx).screen_text()
            })
        };

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-empty-Terminal", cx);
        })
        .unwrap();
        settle(&mut cx, 30);
        let tabs = cx.update(|cx| workspace.read(cx).settings.canvas_tabs[&project.id].clone());
        assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Terminal);
        assert_eq!(
            tabs.active_tab().unwrap().path.as_deref(),
            Some(checkout.as_path())
        );

        let mut keys: Vec<(&str, Option<&str>, bool)> = Vec::new();
        for word in ["echo", "girard", "ok"] {
            if !keys.is_empty() {
                keys.push(("space", Some(" "), false));
            }
            keys.extend(
                word.split("")
                    .filter(|c| !c.is_empty())
                    .map(|c| (c, Some(c), false)),
            );
        }
        keys.push(("enter", None, false));
        type_keys(&mut cx, &keys);
        // Ctrl+B is Girard's sidebar shortcut, but the focused shell gets it.
        type_keys(&mut cx, &[("b", None, true)]);
        type_keys(&mut cx, &[("c", None, true)]);
        settle(&mut cx, 20);
        assert!(
            !sidebar_toggled.get(),
            "Ctrl+B reached the sidebar shortcut"
        );
        let text = screen(&mut cx);
        assert!(text.matches("girard ok").count() >= 2, "{text}");
        cx.update(|cx| {
            let w = workspace.read(cx);
            let terminal = w.terminals.values().next().unwrap();
            terminal.view.read(cx).type_text(concat!(
                "clear; printf '",
                r"\033[31mred \033[1;32mbold-green\033[0m \033[4munderline\033[0m ",
                r"\033[7minverse\033[0m \033[2mdim\033[0m \033[9mstrike\033[0m\n",
                r"\033[38;5;208m256-orange \033[38;2;80;160;255mtruecolor \033[44;37m blue-bg \033[0m\n",
                r"see https://example.com/docs and \033]8;;https://girard.dev\033\\a link\033]8;;\033\\\n",
                r"wide: 日本語 ok\n",
                "'\r"
            ));
        });
        settle(&mut cx, 15);
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("terminal-{appearance}.png")))
            .unwrap();

        // A bigger font from Settings → General fits fewer cells.
        let grid = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                let terminal = w.terminals.values().next().unwrap();
                terminal
                    .view
                    .read(cx)
                    .grid_size()
                    .expect("the grid was drawn")
            })
        };
        let (cols, rows) = grid(&mut cx);
        cx.update(|cx| {
            cx.set_global(crate::canvas::terminal::font::TerminalFont {
                family: None,
                size: Some(24.),
            })
        });
        settle(&mut cx, 5);
        let (large_cols, large_rows) = grid(&mut cx);
        assert!(
            large_cols < cols && large_rows < rows,
            "{cols}x{rows} -> {large_cols}x{large_rows}"
        );
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("terminal-{appearance}-large.png")))
            .unwrap();
    }
}

/// The header's Launch button runs `mise run dev` with a free `PORT` in a
/// canvas terminal in the session's folder, and opens the app in a browser
/// tab once it listens. Stopping and restarting it keep the terminal and the
/// port, also when the app ignores Ctrl+C.
#[test]
#[ignore = "requires Vulkan and mise; starts a shell"]
fn launch_dev_runs_in_a_terminal() {
    use crate::{canvas::CanvasTool, session::Session, store};
    if std::process::Command::new("mise")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("mise isn't installed; skipping");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("checkout");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::write(
        checkout.join("mise.toml"),
        "[tasks.dev]\nrun = \"echo launch-$((PORT + 0))-ok; trap '' INT; exec python3 -m http.server $PORT\"\n",
    )
    .unwrap();
    let project = store::ProjectRecord::new("Launch".into(), checkout.clone());
    // SAFETY: this ignored test runs alone, before any shell thread starts.
    unsafe {
        std::env::set_var("SHELL", "/bin/sh");
        std::env::set_var("MISE_TRUSTED_CONFIG_PATHS", &checkout);
    }
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        crate::canvas::terminal::init(cx, &[]);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1240.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.title = "Launch".into();
                let session = cx.new(|cx| Session::new(record, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
                w.settings.canvas_tabs.clear();
                w.settings.canvas_open = false;
                cx.notify();
            });
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = workspace.unwrap();
    // mise and the shell run on real threads: give them wall-clock time.
    // Frames aren't drawn meanwhile: a drawn browser tab would need CEF.
    let settle = |cx: &mut HeadlessAppContext, rounds: usize| {
        for _ in 0..rounds {
            std::thread::sleep(Duration::from_millis(100));
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(100));
        }
    };
    let click = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("launch-dev", cx);
        })
        .unwrap();
    };
    let tabs_of = |cx: &mut HeadlessAppContext, tool: CanvasTool| {
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.settings
                .canvas_tabs
                .get(&project.id)
                .map(|tabs| {
                    tabs.tabs
                        .iter()
                        .filter(|t| t.tool == tool)
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    };
    let terminal_tabs = |cx: &mut HeadlessAppContext| tabs_of(cx, CanvasTool::Terminal);

    click(&mut cx);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut text = String::new();
    let mut port = None;
    while std::time::Instant::now() < deadline {
        settle(&mut cx, 5);
        (text, port) = cx.update(|cx| {
            let w = workspace.read(cx);
            let text = w
                .terminals
                .values()
                .next()
                .map(|t| t.view.read(cx).screen_text())
                .unwrap_or_default();
            (text, w.launches.values().next().map(|l| l.port))
        });
        if port.is_some_and(|port| text.contains(&format!("launch-{port}-ok")))
            && !tabs_of(&mut cx, CanvasTool::Browser).is_empty()
        {
            break;
        }
    }
    let port = port.expect("the launch has a port");
    assert!(text.contains(&format!("launch-{port}-ok")), "{text}");
    let tabs = terminal_tabs(&mut cx);
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs[0].path.as_deref(), Some(checkout.as_path()));
    assert!(cx.update(|cx| workspace.read(cx).settings.canvas_open));
    let browsers = tabs_of(&mut cx, CanvasTool::Browser);
    assert_eq!(browsers.len(), 1, "the app opens in a browser tab");
    assert_eq!(
        browsers[0].url.as_deref(),
        Some(format!("http://localhost:{port}").as_str())
    );

    // Back on the terminal, so the frame the click needs draws no browser.
    let terminal = tabs[0].id.clone();
    cx.update(|cx| {
        workspace.update(cx, |w, _| {
            if let Some(tabs) = w.settings.canvas_tabs.get_mut(&project.id) {
                tabs.select(&terminal);
            }
        })
    });
    use crate::workspace::launch_dev::LaunchState;
    let reach = |cx: &mut HeadlessAppContext, state: LaunchState| {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            settle(cx, 5);
            let (now, on, screen) = cx.update(|cx| {
                let w = workspace.read(cx);
                let screen = w.terminals.values().next().unwrap().view.read(cx);
                let launch = w.launches.values().next().unwrap();
                (launch.state, launch.port, screen.screen_text())
            });
            if now == state {
                assert_eq!(on, port);
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{now:?}, not {state:?}:\n{screen}"
            );
        }
    };
    let id = cx.update(|cx| workspace.read(cx).launches.keys().next().unwrap().clone());
    reach(&mut cx, LaunchState::Up);
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| w.stop_launch(&id, window, cx))
    })
    .unwrap();
    reach(&mut cx, LaunchState::Down);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    click(&mut cx);
    reach(&mut cx, LaunchState::Up);
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| w.restart_launch(&id, window, cx))
    })
    .unwrap();
    reach(&mut cx, LaunchState::Starting);
    reach(&mut cx, LaunchState::Up);
    assert_eq!(terminal_tabs(&mut cx).len(), 1, "it keeps its terminal");
    assert_eq!(tabs_of(&mut cx, CanvasTool::Browser).len(), 1);
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| w.stop_launch(&id, window, cx))
    })
    .unwrap();
    reach(&mut cx, LaunchState::Down);

    // Another program gets the port: the stopped app isn't running again.
    let other = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    settle(&mut cx, 80);
    reach(&mut cx, LaunchState::Down);
    drop(other);

    // The user runs something in the terminal, and something behind it:
    // launching again leaves both alone and takes a terminal of its own.
    let first = cx.update(|cx| workspace.read(cx).terminals.keys().next().unwrap().clone());
    let screen = |cx: &mut HeadlessAppContext, tab: &str| {
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.terminals[tab].view.read(cx).screen_text()
        })
    };
    cx.update(|cx| {
        workspace.read(cx).terminals[&first]
            .view
            .read(cx)
            .type_text("sh -c 'sleep 8; echo behind-$((2 + 2))' &\rsh -c 'sleep 8; echo tests-$((3 + 4))'\r")
    });
    settle(&mut cx, 10);
    click(&mut cx);
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let second = loop {
        settle(&mut cx, 5);
        let found = cx.update(|cx| {
            let w = workspace.read(cx);
            let launch = w.launches.values().next().unwrap();
            (launch.state == LaunchState::Up).then(|| (launch.tab.clone(), launch.port))
        });
        if let Some(found) = found {
            break found;
        }
        assert!(std::time::Instant::now() < deadline, "not launched again");
    };
    assert_ne!(second.0, first);
    assert_ne!(second.1, port);
    assert_eq!(terminal_tabs(&mut cx).len(), 2);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        settle(&mut cx, 5);
        let text = screen(&mut cx, &first);
        if text.contains("tests-7") && text.contains("behind-4") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{text}");
    }

    // Stopping an app put in the background ends it, not what runs in front.
    cx.update(|cx| {
        let w = workspace.read(cx);
        w.terminals[&second.0].view.read(cx).type_text("\x1a")
    });
    settle(&mut cx, 5);
    cx.update(|cx| {
        let w = workspace.read(cx);
        w.terminals[&second.0]
            .view
            .read(cx)
            .type_text("bg\rsh -c 'sleep 12; echo tests-$((4 + 5))'\r")
    });
    settle(&mut cx, 5);
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| w.stop_launch(&id, window, cx))
    })
    .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        settle(&mut cx, 5);
        let text = screen(&mut cx, &second.0);
        if text.contains("tests-9") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{text}");
    }
    let state = cx.update(|cx| workspace.read(cx).launches.values().next().unwrap().state);
    assert_eq!(state, LaunchState::Down);
    assert!(std::net::TcpStream::connect(("127.0.0.1", second.1)).is_err());
}

/// A command run in a sandboxed terminal while its container starts runs
/// once the shell does, with the environment the terminal was given.
#[test]
#[ignore = "requires Vulkan; starts a shell"]
fn container_terminal_runs_a_queued_command() {
    use crate::canvas::terminal::view::TerminalView;
    use std::os::unix::fs::PermissionsExt as _;
    let temp = tempfile::tempdir().unwrap();
    // Stands in for `podman exec`: runs what follows the container's name
    // in the `-w` folder, with the `-e NAME=value` settings.
    let podman = temp.path().join("podman");
    std::fs::write(
        &podman,
        "#!/bin/sh\nshift\ndir=.\nwhile [ $# -gt 0 ]; do\n  case \"$1\" in\n    \
         -i|-t) shift ;;\n    -w) dir=$2; shift 2 ;;\n    \
         -e) case \"$2\" in *=*) export \"$2\" ;; esac; shift 2 ;;\n    \
         *) shift; break ;;\n  esac\ndone\ncd \"$dir\" && exec \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&podman, std::fs::Permissions::from_mode(0o755)).unwrap();
    let exec = agent_core::container::ContainerExec {
        podman,
        container: "girard-test".into(),
    };
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        crate::canvas::terminal::init(cx, &[]);
    });
    let dir = temp.path().to_path_buf();
    let view = cx.update(|cx| {
        let view = cx.new(|cx| {
            TerminalView::in_container(
                &dir,
                "Test",
                vec![("LAUNCH_NOTE".into(), "queued".into())],
                gpui_kit::Task::ready(Ok(exec)),
                cx,
            )
        });
        view.update(cx, |view, _| {
            view.run_command("echo ran-$LAUNCH_NOTE-$(pwd)")
        });
        view
    });
    let expected = format!("ran-queued-{}", dir.display());
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut text = String::new();
    while std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        cx.run_until_parked();
        text = cx.update(|cx| view.read(cx).screen_text());
        if text.contains(&expected) {
            break;
        }
    }
    assert!(text.contains(&expected), "{text}");
}

/// A headless app with the browser engine started as the app starts it, or
/// `None` when the girard binary its subprocesses run from isn't built.
fn browser_test_app() -> Option<HeadlessAppContext> {
    let Some(girard) = crate::canvas::browser::test_subprocess_binary() else {
        eprintln!("build the girard binary first: cargo build -p girard");
        return None;
    };
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        crate::canvas::browser::init(cx);
        crate::canvas::browser::init_test_runtime(girard, cx);
    });
    Some(cx)
}

/// One turn of [`poll_until`].
const BROWSER_TICK: Duration = Duration::from_millis(100);

/// Runs the app until `done` holds, for up to `ticks` turns of
/// [`BROWSER_TICK`], drawing `window`'s frames: the browser runs on real
/// threads and needs wall-clock time. Returns whether `done` held.
fn poll_until(
    cx: &mut HeadlessAppContext,
    window: Option<AnyWindowHandle>,
    ticks: u32,
    mut done: impl FnMut(&mut HeadlessAppContext) -> bool,
) -> bool {
    for _ in 0..ticks {
        if done(cx) {
            return true;
        }
        std::thread::sleep(BROWSER_TICK);
        cx.run_until_parked();
        if let Some(window) = window {
            cx.update_window(window, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.advance_clock(BROWSER_TICK);
    }
    done(cx)
}

/// Lets the browser run for `ticks` turns of [`BROWSER_TICK`].
fn settle(cx: &mut HeadlessAppContext, window: Option<AnyWindowHandle>, ticks: u32) {
    poll_until(cx, window, ticks, |_| false);
}

/// The value of `expression` in `page`, once settled when it's a promise.
fn evaluate(
    cx: &mut HeadlessAppContext,
    window: Option<AnyWindowHandle>,
    page: &Entity<gpui_web::WebView>,
    expression: &str,
) -> serde_json::Value {
    let result = std::rc::Rc::new(std::cell::RefCell::new(None));
    cx.update(|cx| {
        let call = page.read(cx).evaluate(expression, cx);
        let result = result.clone();
        cx.spawn(async move |_| *result.borrow_mut() = Some(call.await))
            .detach();
    });
    let answered = poll_until(cx, window, 300, |_| result.borrow().is_some());
    assert!(answered, "no answer to {expression}");
    let value = result.borrow_mut().take().unwrap();
    value.unwrap_or_else(|e| panic!("{expression}: {e}"))
}

/// Waits for `page`'s title to be `want`.
fn wait_for_title(
    cx: &mut HeadlessAppContext,
    window: Option<AnyWindowHandle>,
    page: &Entity<gpui_web::WebView>,
    want: &str,
) {
    let title = |cx: &mut HeadlessAppContext| cx.update(|cx| page.read(cx).title());
    if !poll_until(cx, window, 300, |cx| title(cx) == want) {
        panic!("title {:?}, wanted {want}", title(cx));
    }
}

/// A browser tab in the canvas: a page loads, takes a click and typing, and
/// shows in both appearances. Needs Vulkan, and the girard binary built (CEF
/// runs its subprocesses from it): `cargo build -p girard` first.
#[test]
#[ignore = "requires Vulkan and a built girard binary; writes screenshots under target/browser-test"]
fn browser_preview() {
    use crate::{canvas::CanvasTool, session::Session, store};
    use gpui_kit::{Keystroke, Modifiers};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/browser-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Browser preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let start = "data:text/html,<title>Start</title><style>body{font:16px sans-serif}</style>\
<button style='display:block;width:200px;height:60px' onclick=\"document.title='clicked'\">Press</button>\
<input style='display:block;width:200px;height:30px' oninput=\"document.title='typed '+this.value\">\
<p>Hello from the canvas browser.</p>";
    // One app for both appearances: CEF starts once per process.
    let Some(mut cx) = browser_test_app() else {
        return;
    };
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1240.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.project_orchestrator = true;
                record.title = "Orchestrator".into();
                let session = cx.new(|cx| Session::new(record, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
                w.settings.canvas_tabs.clear();
                w.settings.canvas_open = true;
                w.settings.canvas_width = Some(620.);
                cx.notify();
            });
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = workspace.unwrap();
    let window = Some(handle.into());

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("canvas-empty-Browser", cx);
    })
    .unwrap();
    settle(&mut cx, window, 5);
    let tabs = cx.update(|cx| workspace.read(cx).settings.canvas_tabs[&project.id].clone());
    assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Browser);

    let browser = cx.update(|cx| {
        workspace
            .read(cx)
            .browsers
            .values()
            .next()
            .expect("a browser tab is open")
            .view
            .clone()
    });
    let page = cx.update(|cx| browser.read(cx).page().clone());
    cx.update_window(handle.into(), |_, window, cx| {
        browser.update(cx, |view, cx| view.navigate(start.to_string(), window, cx))
    })
    .unwrap();
    wait_for_title(&mut cx, window, &page, "Start");
    settle(&mut cx, window, 20);
    let origin = cx
        .update(|cx| browser.read(cx).page_origin())
        .expect("the page is laid out");
    let click = |cx: &mut HeadlessAppContext, x: f32, y: f32| {
        let position = origin + gpui_kit::point(px(x), px(y));
        cx.update_window(handle.into(), |_, window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button: gpui_kit::MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    button: gpui_kit::MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
        })
        .unwrap();
    };
    click(&mut cx, 50., 30.);
    wait_for_title(&mut cx, window, &page, "clicked");
    click(&mut cx, 50., 80.);
    settle(&mut cx, window, 3);
    cx.update_window(handle.into(), |_, window, cx| {
        for key in ["h", "i"] {
            window.dispatch_keystroke(
                Keystroke {
                    modifiers: Modifiers::default(),
                    key: key.into(),
                    key_char: Some(key.into()),
                },
                cx,
            );
        }
    })
    .unwrap();
    wait_for_title(&mut cx, window, &page, "typed hi");
    // Copy and paste through the system clipboard.
    cx.update(|cx| {
        page.read(cx).select_all();
        page.update(cx, |page, cx| page.copy(cx));
    });
    let copied = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| cx.read_from_clipboard().and_then(|i| i.text()))
    };
    poll_until(&mut cx, window, 50, |cx| {
        copied(cx).as_deref() == Some("hi")
    });
    assert_eq!(copied(&mut cx).as_deref(), Some("hi"));
    cx.update(|cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("yo".into()));
        page.read(cx).select_all();
        page.update(cx, |page, cx| page.paste_from_clipboard(cx));
    });
    wait_for_title(&mut cx, window, &page, "typed yo");
    settle(&mut cx, window, 10);
    let url = cx.update(|cx| {
        workspace.read(cx).settings.canvas_tabs[&project.id]
            .active_tab()
            .unwrap()
            .url
            .clone()
    });
    assert!(url.unwrap().starts_with("data:text/html"));
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        cx.update(|cx| Theme::change(mode, None, cx));
        settle(&mut cx, window, 10);
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("browser-{appearance}.png")))
            .unwrap();
    }
    // The page's context menu, then its DevTools docked under it.
    let position = origin + gpui_kit::point(px(120.), px(140.));
    cx.update_window(handle.into(), |_, window, cx| {
        for input in [
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }),
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Right,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
        ] {
            window.dispatch_event(input, cx);
        }
    })
    .unwrap();
    for _ in 0..50 {
        if cx.update(|cx| browser.read(cx).menu_open()) {
            break;
        }
        settle(&mut cx, window, 1);
    }
    assert!(
        cx.update(|cx| browser.read(cx).menu_open()),
        "no context menu"
    );
    settle(&mut cx, window, 3);
    cx.capture_screenshot(handle.into())
        .unwrap()
        .save(output.join("browser-menu.png"))
        .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.dispatch_keystroke(
            crate::keystroke("escape", cx.platform_info().os).unwrap(),
            cx,
        );
        browser.update(cx, |view, cx| {
            view.toggle_devtools(Some(gpui_kit::point(px(50.), px(30.))), window, cx)
        });
    })
    .unwrap();
    let devtools_open =
        |cx: &mut HeadlessAppContext| cx.update(|cx| browser.read(cx).devtools().is_some());
    for _ in 0..150 {
        if devtools_open(&mut cx) {
            break;
        }
        settle(&mut cx, window, 1);
    }
    assert!(devtools_open(&mut cx), "DevTools didn't open");
    // Connected, the frontend names the page it inspects.
    let devtools_title = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let view = browser.read(cx);
            view.devtools()
                .map(|d| d.read(cx).title())
                .unwrap_or_default()
        })
    };
    for _ in 0..150 {
        if devtools_title(&mut cx).starts_with("DevTools - ") {
            break;
        }
        settle(&mut cx, window, 1);
    }
    assert!(
        devtools_title(&mut cx).starts_with("DevTools - "),
        "DevTools didn't connect: {:?}",
        devtools_title(&mut cx)
    );
    settle(&mut cx, window, 40);
    cx.capture_screenshot(handle.into())
        .unwrap()
        .save(output.join("browser-devtools.png"))
        .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.dispatch_action(Box::new(crate::canvas::browser::BrowserToggleDevTools), cx);
    })
    .unwrap();
    for _ in 0..100 {
        if !devtools_open(&mut cx) {
            break;
        }
        settle(&mut cx, window, 1);
    }
    assert!(!devtools_open(&mut cx), "DevTools didn't close");
    cx.update(|cx| {
        crate::canvas::browser::hub::hub(cx)
            .update(cx, |hub, _| hub.shutdown(Duration::from_secs(3)))
    });
}

/// With remote debugging on, as the app has it, the user's pages don't say
/// they're automated (bot checks turn the user away when they do), and
/// agents' pages do, from their first document's first script on, after
/// navigating and in the popups they open. Needs a display (`xvfb-run -a`)
/// and the girard binary built.
#[test]
#[ignore = "requires a display and a built girard binary"]
fn browser_automation_flag() {
    use crate::canvas::browser::{
        Owner,
        hub::{self, HubEvent},
    };
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let Some(mut cx) = browser_test_app() else {
        return;
    };
    // Each page puts what its first script saw into its title. They come
    // from a server: pages can't open data: URLs at the top level.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{BufRead as _, Write as _};
        for mut stream in server.incoming().map_while(Result::ok) {
            let mut request = String::new();
            std::io::BufReader::new(&stream)
                .read_line(&mut request)
                .ok();
            let name = request.split(' ').nth(1).unwrap_or("/");
            let body = format!(
                "<title>{}</title><script>document.title += ' ' + navigator.webdriver</script>",
                name.trim_start_matches('/')
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .ok();
        }
    });
    let url = |name: &str| format!("http://127.0.0.1:{port}/{name}");
    let popups = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let _popups = cx.update(|cx| {
        let popups = popups.clone();
        let hub = hub::hub(cx);
        cx.subscribe(&hub, move |_, event: &HubEvent, _| {
            if let HubEvent::Opened { page, owner, .. } = event {
                popups.borrow_mut().push((owner.clone(), page.clone()));
            }
        })
    });
    let check = |cx: &mut HeadlessAppContext, page: &Entity<gpui_web::WebView>, name: &str| {
        let automated = name.starts_with("agent");
        // When its first script ran, and now.
        wait_for_title(cx, None, page, &format!("{name} {automated}"));
        let now = evaluate(cx, None, page, "navigator.webdriver");
        assert_eq!(now, json!(automated), "{name}");
    };
    let open = |cx: &mut HeadlessAppContext, owner: Owner, name: &str| {
        let url = url(name);
        let page =
            cx.update(|cx| hub::hub(cx).update(cx, |hub, cx| hub.open("probe", &url, owner, cx)));
        check(cx, &page, name);
        page
    };
    let user = open(&mut cx, Owner::User, "user");
    let agent = open(&mut cx, Owner::Session("s1".into()), "agent");
    cx.update(|cx| agent.update(cx, |agent, _| agent.load_url(&url("agent-next"))));
    check(&mut cx, &agent, "agent-next");
    for (opener, name) in [(&user, "user-popup"), (&agent, "agent-popup")] {
        // As if from a click: pages without one can't open popups.
        let expression = format!("window.open('{}') !== null", url(name));
        let open = cx.update(|cx| {
            opener.read(cx).devtools_call(
                "Runtime.evaluate",
                json!({ "expression": expression, "userGesture": true, "returnByValue": true }),
                cx,
            )
        });
        cx.update(|cx| cx.background_spawn(open).detach());
    }
    let opened = poll_until(&mut cx, None, 300, |_| popups.borrow().len() == 2);
    assert!(opened, "two popups opened");
    let popups = popups.borrow().clone();
    for (owner, popup) in popups {
        let name = if owner.is_some() {
            "agent-popup"
        } else {
            "user-popup"
        };
        check(&mut cx, &popup, name);
    }
    cx.update(|cx| hub::hub(cx).update(cx, |hub, _| hub.shutdown(Duration::from_secs(3))));
}

/// A user's browser tab against a Cloudflare challenge: prints what the page
/// sees of the browser, then opens the challenge and clicks its checkbox the
/// way a person would. Needs Vulkan, a display (`xvfb-run -a`), the network
/// and the girard binary built. Screenshots go to target/cloudflare-probe.
/// `GIRARD_PROBE_URL` picks the challenge, `GIRARD_PROBE_CLICK=x,y` where to
/// click in the page (find it in before.png; without it the probe stops
/// there) and `GIRARD_PROBE_SCRIPT` a fingerprint script of your own.
#[test]
#[ignore = "requires Vulkan, a display, the network and a built girard binary"]
fn cloudflare_probe() {
    use crate::{canvas::CanvasTool, session::Session, store};
    use gpui_kit::Modifiers;
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/cloudflare-probe");
    std::fs::create_dir_all(&output).unwrap();
    let challenge = std::env::var("GIRARD_PROBE_URL")
        .unwrap_or_else(|_| "https://nopecha.com/demo/cloudflare".into());
    let script = std::env::var("GIRARD_PROBE_SCRIPT")
        .map(|path| std::fs::read_to_string(path).unwrap())
        .unwrap_or_else(|_| {
            "({ webdriver: navigator.webdriver, ua: navigator.userAgent, \
             screen: [screen.width, screen.height], inner: [innerWidth, innerHeight], \
             outer: [outerWidth, outerHeight] })"
                .into()
        });
    let click_at = std::env::var("GIRARD_PROBE_CLICK").ok().map(|at| {
        at.split_once(',')
            .and_then(|(x, y)| Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?)))
            .unwrap_or_else(|| panic!("GIRARD_PROBE_CLICK={at} isn't x,y"))
    });
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Cloudflare probe".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let Some(mut cx) = browser_test_app() else {
        return;
    };
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1240.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.project_orchestrator = true;
                record.title = "Orchestrator".into();
                let session = cx.new(|cx| Session::new(record, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
                w.settings.canvas_tabs.clear();
                w.settings.canvas_open = true;
                w.settings.canvas_width = Some(760.);
                cx.notify();
            });
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let window = Some(handle.into());
    let workspace = workspace.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("canvas-empty-Browser", cx);
    })
    .unwrap();
    settle(&mut cx, window, 5);
    let tabs = cx.update(|cx| workspace.read(cx).settings.canvas_tabs[&project.id].clone());
    assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Browser);
    let browser = cx.update(|cx| {
        workspace
            .read(cx)
            .browsers
            .values()
            .next()
            .expect("a browser tab is open")
            .view
            .clone()
    });
    let page = cx.update(|cx| browser.read(cx).page().clone());
    let title = |cx: &mut HeadlessAppContext| cx.update(|cx| page.read(cx).title());
    let navigate = |cx: &mut HeadlessAppContext, url: &str| {
        cx.update_window(handle.into(), |_, window, cx| {
            browser.update(cx, |view, cx| view.navigate(url.to_string(), window, cx))
        })
        .unwrap();
    };
    let screenshot = |cx: &mut HeadlessAppContext, name: &str| {
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(name))
            .unwrap();
    };
    // What a real site's page sees, not an error page's.
    navigate(&mut cx, "https://example.com/");
    wait_for_title(&mut cx, window, &page, "Example Domain");
    let fingerprint = match evaluate(&mut cx, window, &page, &script) {
        serde_json::Value::String(text) => text,
        value => serde_json::to_string_pretty(&value).unwrap(),
    };
    std::fs::write(output.join("fingerprint.json"), &fingerprint).unwrap();
    eprintln!("fingerprint: {fingerprint}");

    navigate(&mut cx, &challenge);
    settle(&mut cx, window, 120);
    eprintln!("challenge title: {:?}", title(&mut cx));
    screenshot(&mut cx, "before.png");
    let passed = click_at.map(|(x, y)| {
        let origin = cx
            .update(|cx| browser.read(cx).page_origin())
            .expect("the page is laid out");
        // A person's pointer arrives before it clicks.
        for (dx, dy) in [(-40., 25.), (-20., 12.), (-6., 4.), (0., 0.)] {
            let position = origin + gpui_kit::point(px(x + dx), px(y + dy));
            cx.update_window(handle.into(), |_, window, cx| {
                window.dispatch_event(
                    gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                        position,
                        pressed_button: None,
                        modifiers: Modifiers::default(),
                    }),
                    cx,
                );
            })
            .unwrap();
            settle(&mut cx, window, 1);
        }
        let position = origin + gpui_kit::point(px(x), px(y));
        cx.update_window(handle.into(), |_, window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button: gpui_kit::MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
        })
        .unwrap();
        settle(&mut cx, window, 1);
        cx.update_window(handle.into(), |_, window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    button: gpui_kit::MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
        })
        .unwrap();
        let passed = poll_until(&mut cx, window, 300, |cx| {
            !title(cx).contains("Just a moment")
        });
        eprintln!("after click: {:?}", title(&mut cx));
        screenshot(&mut cx, "after.png");
        passed
    });
    cx.update(|cx| {
        crate::canvas::browser::hub::hub(cx)
            .update(cx, |hub, _| hub.shutdown(Duration::from_secs(3)))
    });
    match passed {
        Some(passed) => assert!(passed, "the challenge didn't let the page through"),
        None => eprintln!("set GIRARD_PROBE_CLICK=x,y (page coordinates) to click the checkbox"),
    }
}

/// The real chrome-devtools-mcp, through Girard's peer server and CDP proxy,
/// on the embedded browser: an agent sees and drives only its own pages,
/// and the pages it opens become canvas tabs. Needs Vulkan, Node.js and the
/// girard binary built; the first run downloads chrome-devtools-mcp.
#[test]
#[ignore = "requires Vulkan, npx and a built girard binary"]
fn browser_agent_tools() {
    use crate::canvas::browser::Owner;
    use crate::{canvas::CanvasTool, session::Session, store};
    use agent_core::McpTransport;
    use serde_json::json;

    let Some(npx) = crate::canvas::browser::npx() else {
        eprintln!("no npx");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Agent browser".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let Some(mut cx) = browser_test_app() else {
        return;
    };
    let mut workspace = None;
    let mut session_id = String::new();
    let handle = cx
        .open_window(size(px(1240.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.project_orchestrator = true;
                record.title = "Orchestrator".into();
                session_id = record.id.clone();
                let session = cx.new(|cx| Session::new(record, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
                w.settings.canvas_tabs.clear();
                w.settings.canvas_open = true;
                // The user's own page, which the agent must not see.
                let page = w.open_page(
                    &project.id,
                    "data:text/html,<title>User page</title>",
                    Owner::User,
                    cx,
                );
                w.add_browser_tab(project.id.clone(), page, "data:,".into(), None, cx);
                cx.notify();
            });
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = workspace.unwrap();
    let server = cx.update(|cx| {
        workspace
            .read(cx)
            .peers
            .as_ref()
            .expect("the peer server runs")
            .browser_mcp_server(&session_id, &npx)
    });
    let McpTransport::Stdio { command, args, env } = server.transport else {
        panic!("chrome-devtools-mcp runs as a process")
    };

    // The agent's side runs on a thread while the app runs here.
    let (done_tx, done) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(move || {
            let mut mcp = BrowserMcp::start(command, args, env);
            mcp.tool(
                "new_page",
                json!({ "url": "data:text/html,<title>Agent page</title><button onclick=\"document.title='clicked'\">Press</button>" }),
            );
            let pages = mcp.tool("list_pages", json!({}));
            eprintln!("{pages}");
            assert!(pages.contains("Agent page"), "{pages}");
            assert!(!pages.contains("User page"), "{pages}");
            let page_id = page_id(&pages, "Agent page");
            let snapshot = mcp.tool("take_snapshot", json!({ "pageId": page_id }));
            let uid = button_uid(&snapshot, "Press");
            mcp.tool("click", json!({ "uid": uid, "pageId": page_id }));
            let title = mcp.tool(
                "evaluate_script",
                json!({ "function": "() => document.title", "pageId": page_id }),
            );
            assert!(title.contains("clicked"), "{title}");
        });
        done_tx.send(result.map_err(panic_message)).ok();
    });
    let mut result = None;
    poll_until(&mut cx, Some(handle.into()), 4000, |_| {
        result = result.take().or_else(|| done.try_recv().ok());
        result.is_some()
    });
    let result = result.expect("the agent finished in time");
    let tabs = cx.update(|cx| workspace.read(cx).settings.canvas_tabs[&project.id].clone());
    let agent_tabs = tabs
        .tabs
        .iter()
        .filter(|t| {
            t.tool == CanvasTool::Browser && t.owner.as_deref() == Some(session_id.as_str())
        })
        .count();
    cx.update(|cx| {
        crate::canvas::browser::hub::hub(cx)
            .update(cx, |hub, _| hub.shutdown(Duration::from_secs(3)))
    });
    result.unwrap();
    // The blank page the agent got on connecting, and the one it opened.
    assert_eq!(agent_tabs, 2, "{tabs:?}");
}

/// Sign-in popups, the way OAuth logins (Backstage, for one) open them: a
/// `window.open` popup that posts a message to its opener and closes. The
/// user's popups work with or without an agent's browser tools connected,
/// and an agent sees and drives the popups of its own pages. Needs Vulkan,
/// Node.js and the girard binary built.
#[test]
#[ignore = "requires Vulkan, npx and a built girard binary"]
fn browser_popups() {
    use crate::canvas::browser::{Owner, hub::HubEvent};
    use crate::{canvas::CanvasTool, session::Session, store};
    use agent_core::McpTransport;
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc};

    let target_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let girard = target_dir.join("debug/girard");
    let Some(npx) = crate::canvas::browser::npx() else {
        eprintln!("no npx");
        return;
    };
    if !girard.exists() {
        eprintln!("build the girard binary first: {}", girard.display());
        return;
    }
    let site = popup_site();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Browser popups".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        crate::canvas::browser::init(cx);
        gpui_web::init(
            gpui_web::RuntimeOptions {
                root_cache_dir: crate::canvas::browser::cef_dir(),
                download_dir: None,
                // Tests can't reserve fds 3 and 4.
                remote_debugging: gpui_web::RemoteDebugging::Port,
                log_level: gpui_web::LogLevel::Warning,
                log_file: None,
                user_agent_product: None,
                system_dns: true,
                allow_local_network: true,
                subprocess_path: Some(girard.clone()),
            },
            cx,
        );
    });
    let mut workspace = None;
    let mut user_page = None;
    let mut session_id = String::new();
    let handle = cx
        .open_window(size(px(1240.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.project_orchestrator = true;
                record.title = "Orchestrator".into();
                session_id = record.id.clone();
                let session = cx.new(|cx| Session::new(record, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
                w.settings.canvas_tabs.clear();
                w.settings.canvas_open = true;
                let url = format!("{site}/opener");
                let page = w.open_page(&project.id, &url, Owner::User, cx);
                w.add_browser_tab(project.id.clone(), page.clone(), url, None, cx);
                user_page = Some(page);
                cx.notify();
            });
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = workspace.unwrap();
    let user_page = user_page.unwrap();
    // The browser runs on real threads: give it wall-clock time.
    let pump = |cx: &mut HeadlessAppContext| {
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.advance_clock(Duration::from_millis(50));
    };
    let user_tabs = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            workspace.read(cx).settings.canvas_tabs[&project.id]
                .tabs
                .iter()
                .filter(|t| t.tool == CanvasTool::Browser && t.owner.is_none())
                .count()
        })
    };
    let title = |cx: &mut HeadlessAppContext| cx.update(|cx| user_page.read(cx).title());
    let wait = |cx: &mut HeadlessAppContext,
                what: &str,
                done: &dyn Fn(&mut HeadlessAppContext) -> bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !done(cx) {
            assert!(std::time::Instant::now() < deadline, "{what}");
            pump(cx);
        }
    };
    let settle_frames = |cx: &mut HeadlessAppContext| {
        for _ in 0..10 {
            pump(cx);
        }
    };
    // A left click at `position` in the window, through GPUI's input path.
    let click = |cx: &mut HeadlessAppContext, position: gpui_kit::Point<gpui_kit::Pixels>| {
        use gpui_kit::{Modifiers, MouseButton, PlatformInput};
        cx.update_window(handle.into(), |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
        })
        .unwrap();
    };
    // What the hub reports: the popups it adopted, and the pages that closed.
    let opened = Rc::new(RefCell::new(
        Vec::<gpui_kit::Entity<gpui_web::WebView>>::new(),
    ));
    let closed = Rc::new(RefCell::new(Vec::<gpui_kit::EntityId>::new()));
    let _hub_events = cx.update(|cx| {
        let hub = crate::canvas::browser::hub::hub(cx);
        let (opened, closed) = (opened.clone(), closed.clone());
        cx.subscribe(&hub, move |_, event: &HubEvent, _| match event {
            HubEvent::Opened { page, .. } => opened.borrow_mut().push(page.clone()),
            HubEvent::Closed { page } => closed.borrow_mut().push(*page),
            _ => {}
        })
    });
    // Whether a tab still holds `page`, drawn or not.
    let has_tab = |cx: &mut HeadlessAppContext, page: gpui_kit::EntityId| {
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.browsers
                .values()
                .any(|tab| tab.view.read(cx).page().entity_id() == page)
                || w.browser_targets
                    .values()
                    .any(|(_, p)| p.entity_id() == page)
        })
    };
    // The user logs in on their own page with a click: a popup opens in a
    // tab of its own, tells the page it signed in and closes.
    let user_popup = |cx: &mut HeadlessAppContext, when: &str| {
        cx.update(|cx| {
            user_page
                .read(cx)
                .execute_javascript("document.title = 'Opener'")
        });
        wait(cx, &format!("{when}: the page is ready"), &|cx| {
            title(cx) == "Opener"
        });
        // Show the page's tab, so the click reaches it through the canvas.
        let id = user_page.entity_id();
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let tab = w
                    .browsers
                    .iter()
                    .find(|(_, tab)| tab.view.read(cx).page().entity_id() == id)
                    .map(|(tab, _)| tab.clone())
                    .or_else(|| {
                        w.browser_targets
                            .iter()
                            .find(|(_, (_, page))| page.entity_id() == id)
                            .map(|(tab, _)| tab.clone())
                    })
                    .expect("the user's page has a tab");
                w.settings.canvas_tabs.get_mut(&project.id).unwrap().active = Some(tab);
                cx.notify();
            })
        });
        let view = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                workspace
                    .read(cx)
                    .browsers
                    .values()
                    .map(|tab| tab.view.clone())
                    .find(|view| view.read(cx).page().entity_id() == id)
            })
        };
        wait(cx, &format!("{when}: the page is laid out"), &|cx| {
            view(cx).is_some_and(|view| cx.update(|cx| view.read(cx).page_origin().is_some()))
        });
        settle_frames(cx);
        let view = view(cx).unwrap();
        let origin = cx.update(|cx| view.read(cx).page_origin()).unwrap();
        let tabs = user_tabs(cx);
        let popups = opened.borrow().len();
        click(cx, origin + gpui_kit::point(px(50.), px(30.)));
        let popup_tab = std::cell::Cell::new(false);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            popup_tab.set(popup_tab.get() || user_tabs(cx) > tabs);
            if title(cx) == "got signed-in" {
                break;
            }
            if std::time::Instant::now() >= deadline {
                // Whether the page still runs script or sits paused, and how
                // far the popup got.
                let mut answer = cx.update(|cx| user_page.read(cx).evaluate("document.title", cx));
                let mut result = None;
                for _ in 0..60 {
                    pump(cx);
                    result =
                        futures::executor::block_on(futures::future::poll_immediate(&mut answer));
                    if result.is_some() {
                        break;
                    }
                }
                let popup = opened.borrow().get(popups).cloned().map(|popup| {
                    cx.update(|cx| {
                        let page = popup.read(cx);
                        (
                            page.url(),
                            page.title(),
                            page.is_loading(),
                            page.is_closed(),
                            page.target_id(),
                        )
                    })
                });
                panic!(
                    "{when}: the page got the popup's message; title {:?}, popup tab {}, popups adopted {}, page answers {:?}, popup (url, title, loading, closed, target) {:?}",
                    title(cx),
                    popup_tab.get(),
                    opened.borrow().len() - popups,
                    result,
                    popup
                );
            }
            pump(cx);
        }
        let popup = opened
            .borrow()
            .get(popups)
            .map(|page| page.entity_id())
            .unwrap_or_else(|| panic!("{when}: the hub adopted the popup"));
        wait(cx, &format!("{when}: the popup closed"), &|cx| {
            popup_tab.set(popup_tab.get() || user_tabs(cx) > tabs);
            closed.borrow().contains(&popup) && user_tabs(cx) == tabs
        });
        assert!(popup_tab.get(), "{when}: the popup showed in a tab");
        assert!(!has_tab(cx, popup), "{when}: no tab holds the closed popup");
        assert!(has_tab(cx, id), "{when}: the user's page keeps its tab");
    };

    wait(&mut cx, "the user's page loads", &|cx| {
        title(cx) == "Opener"
    });
    user_popup(&mut cx, "without an agent");

    let server = cx.update(|cx| {
        workspace
            .read(cx)
            .peers
            .as_ref()
            .expect("the peer server runs")
            .browser_mcp_server(&session_id, &npx)
    });
    let McpTransport::Stdio { command, args, env } = server.transport else {
        panic!("chrome-devtools-mcp runs as a process")
    };
    // The agent's side runs on a thread while the app runs here: it connects,
    // waits while the user logs in, then logs in on a page of its own.
    let (connected_tx, connected) = std::sync::mpsc::channel::<()>();
    let (go_tx, go) = std::sync::mpsc::channel::<()>();
    let (done_tx, done) = std::sync::mpsc::channel::<Result<(), String>>();
    let opener = format!("{site}/opener?stay");
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut mcp = BrowserMcp::start(command, args, env);
            mcp.tool("list_pages", json!({}));
            connected_tx.send(()).unwrap();
            go.recv().unwrap();
            mcp.tool("new_page", json!({ "url": opener }));
            let pages = mcp.tool("list_pages", json!({}));
            let page_id = page_id(&pages, "Opener");
            let snapshot = mcp.tool("take_snapshot", json!({ "pageId": page_id }));
            let uid = button_uid(&snapshot, "Log in");
            mcp.tool("click", json!({ "uid": uid, "pageId": page_id }));
            let mut pages = String::new();
            for _ in 0..40 {
                pages = mcp.tool("list_pages", json!({}));
                if pages.contains("Popup") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            eprintln!("{pages}");
            assert!(pages.contains("Popup"), "the agent sees its popup: {pages}");
            let title = mcp.tool(
                "evaluate_script",
                json!({ "function": "() => document.title", "pageId": page_id }),
            );
            assert!(title.contains("got signed-in"), "{title}");
        }));
        done_tx.send(result.map_err(panic_message)).ok();
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(400);
    let mut asked = false;
    let result = loop {
        if let Ok(result) = done.try_recv() {
            break result;
        }
        if !asked && connected.try_recv().is_ok() {
            user_popup(&mut cx, "with an agent connected");
            go_tx.send(()).unwrap();
            asked = true;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the agent finished in time"
        );
        pump(&mut cx);
    };
    cx.update(|cx| {
        crate::canvas::browser::hub::hub(cx)
            .update(cx, |hub, _| hub.shutdown(Duration::from_secs(3)))
    });
    result.unwrap();
}

/// Serves a sign-in popup's pages on localhost and returns the site's URL:
/// `/opener` opens `/popup` (with its own query), which posts `signed-in`
/// to its opener and closes, unless the query asks it to `stay`.
fn popup_site() -> String {
    use std::io::{Read as _, Write as _};
    const OPENER: &str = "<title>Opener</title><style>body{margin:0}</style>\
<script>addEventListener('message', e => document.title = 'got ' + e.data)</script>\
<button id=login style='display:block;width:200px;height:60px' \
onclick=\"window.open('/popup' + location.search, 'login', 'popup,width=480,height=600')\">Log in</button>";
    const POPUP: &str = "<title>Popup</title>\
<script>opener.postMessage('signed-in', '*');\
if (!location.search.includes('stay')) setTimeout(() => window.close(), 500)</script>";
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // Chromium opens connections ahead of requests: one thread each.
            std::thread::spawn(move || {
                let mut request = [0; 4096];
                let n = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let body = if path.starts_with("/popup") {
                    POPUP
                } else {
                    OPENER
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .ok();
            });
        }
    });
    site
}

/// chrome-devtools-mcp as an agent runs it, driven over stdio.
struct BrowserMcp {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    lines: std::sync::mpsc::Receiver<String>,
    next: u64,
}

impl BrowserMcp {
    /// Starts the server and opens its MCP session.
    fn start(command: String, args: Vec<String>, env: Vec<(String, String)>) -> Self {
        use std::io::BufRead as _;
        let mut child = std::process::Command::new(command)
            .args(args)
            .envs(env)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (lines_tx, lines) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                lines_tx.send(line).ok();
            }
        });
        let mut mcp = Self {
            child,
            stdin,
            lines,
            next: 0,
        };
        mcp.call(
            "initialize",
            serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "girard-test", "version": "0" } }),
        );
        mcp.send(serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        mcp
    }

    fn send(&mut self, message: serde_json::Value) {
        use std::io::Write as _;
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn call(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.next += 1;
        let id = serde_json::json!(self.next);
        self.send(
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }),
        );
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(180))
                .expect("chrome-devtools-mcp answers");
            let Ok(message) = serde_json::from_str::<serde_json::Value>(&line) else {
                continue;
            };
            if message["id"] == id {
                return message;
            }
        }
    }

    /// Calls tool `name`, failing on a tool error; returns its text.
    fn tool(&mut self, name: &str, args: serde_json::Value) -> String {
        let reply = self.call(
            "tools/call",
            serde_json::json!({ "name": name, "arguments": args }),
        );
        assert!(
            reply["result"]["isError"] != serde_json::json!(true),
            "{name}: {reply}"
        );
        reply["result"]["content"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Drop for BrowserMcp {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// The id `list_pages` gives the page titled `title`.
fn page_id(pages: &str, title: &str) -> u64 {
    pages
        .lines()
        .find(|l| l.contains(title))
        .and_then(|l| l.trim().split(':').next())
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("a page id for {title} in {pages}"))
}

/// The uid of the button labelled `label` in a `take_snapshot`.
fn button_uid(snapshot: &str, label: &str) -> String {
    snapshot
        .lines()
        .find(|l| l.contains(&format!("button \"{label}\"")))
        .and_then(|l| l.split_whitespace().find_map(|w| w.strip_prefix("uid=")))
        .unwrap_or_else(|| panic!("a {label} button in {snapshot}"))
        .to_string()
}

/// What a test thread panicked with.
fn panic_message(panic: Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
        .unwrap_or_default()
}

/// A Markdown file shown in the canvas, in both appearances, before and after
/// it changes on disk.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/markdown-viewer-test"]
fn markdown_viewer_preview() {
    use crate::{session::Session, store};
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/markdown-viewer-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Viewer preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let file = temp.path().join("report.md");
    std::fs::write(&file, MARKDOWN_FIXTURE).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        std::fs::write(&file, MARKDOWN_FIXTURE).unwrap();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1400.), px(1000.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let mut record =
                        store::SessionRecord::new(&project, store::AgentSetup::default());
                    record.title = "Report".into();
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_width = Some(760.);
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        let settle = |cx: &mut HeadlessAppContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(1100));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
        };
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| {
                let scope = project.id.clone();
                assert!(w.open_markdown(scope.clone(), file.clone(), cx));
                // Opening it again reuses the tab.
                assert!(w.open_markdown(scope.clone(), file.clone(), cx));
                assert_eq!(w.settings.canvas_tabs[&scope].tabs.len(), 1);
                assert!(w.settings.canvas_open);
            });
        })
        .unwrap();
        settle(&mut cx);
        let shot = cx.capture_screenshot(handle.into()).unwrap();
        assert_canvas_drawn(&shot, "viewer");
        shot.save(output.join(format!("viewer-{appearance}.png")))
            .unwrap();

        std::fs::write(
            &file,
            "# Rewritten\n\nThe agent changed this file: $a^2+b^2=c^2$.\n",
        )
        .unwrap();
        settle(&mut cx);
        let shot = cx.capture_screenshot(handle.into()).unwrap();
        assert_canvas_drawn(&shot, "reloaded viewer");
        shot.save(output.join(format!("viewer-reloaded-{appearance}.png")))
            .unwrap();
    }
}

/// Fails when the canvas of a 1400px-wide window is blank below its tab and
/// toolbar rows: rendered text leaves many shades where an empty body is one
/// flat colour.
fn assert_canvas_drawn(shot: &image::RgbaImage, what: &str) {
    let scale = shot.width() / 1400;
    // Clear of the chat column beside the canvas.
    let canvas_left = 700 * scale;
    let shades: std::collections::HashSet<_> = (canvas_left..shot.width())
        .flat_map(|x| (110 * scale..shot.height()).map(move |y| (x, y)))
        .map(|(x, y)| shot.get_pixel(x, y).0)
        .collect();
    assert!(shades.len() > 16, "the {what} body is blank");
}

/// A conversation's pictures and diagrams in the image viewer, opened from a
/// Markdown image, zoomed, and stepped to a Mermaid diagram, in both
/// appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/image-viewer-test"]
fn image_viewer_preview() {
    use crate::{session::Session, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/image-viewer-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Viewer preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let gradient = |name: &str, width: u32, height: u32| {
        let path = temp.path().join(name);
        image::RgbImage::from_fn(width, height, |x, y| {
            let checker = ((x / 80) + (y / 80)) % 2 == 0;
            let shade = if checker { 40 } else { 0 };
            image::Rgb([
                (x * 255 / width) as u8,
                (y * 255 / height) as u8,
                180u8.saturating_sub(shade),
            ])
        })
        .save(&path)
        .unwrap();
        store::SavedImage {
            path,
            width,
            height,
        }
    };
    let screenshot = gradient("screenshot.png", 1600, 1000);
    gradient("chart.png", 900, 500);
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let handle = cx
            .open_window(size(px(1400.), px(1000.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let mut record =
                        store::SessionRecord::new(&project, store::AgentSetup::default());
                    record.title = "Pictures".into();
                    record.items.push(store::ChatItem::Tool {
                        id: "t1".into(),
                        name: "screenshot".into(),
                        input: serde_json::json!({}),
                        result: Some("ok".into()),
                        images: vec![screenshot.clone()],
                        is_error: false,
                        nested: false,
                        edit: None,
                    });
                    record.items.push(store::ChatItem::Assistant {
                        text: format!("Here is the chart:\n\n![Revenue chart](chart.png)\n\nAnd the flow:\n\n{}",
                            "```mermaid\nflowchart LR\n    A[Plan] --> B{Approved?}\n    B -->|Yes| C[Implement]\n    B -->|No| A\n```\n"),
                        presentation: None,
                    });
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_open = false;
                });
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let settle = |cx: &mut HeadlessAppContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(1100));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
        };
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        settle(&mut cx);
        shot(&mut cx, "transcript");
        cx.update_window(handle.into(), |_, window, cx| {
            let chart = gpui_kit::base::test_support::snapshots(window)
                .into_iter()
                .filter_map(|snapshot| snapshot.path().last().cloned())
                .find(|id| matches!(id, gpui_kit::ElementId::Name(name) if name.starts_with("markdown-image-")))
                .expect("the Markdown image is clickable");
            window.click(chart, cx);
            assert!(window.has_active_dialog(cx));
        })
        .unwrap();
        settle(&mut cx);
        // The text view the image sits in must not keep focus, or the
        // viewer's keys would go nowhere.
        cx.update_window(handle.into(), |_, window, _| {
            assert_eq!(window.find("image-viewer").focused(), Some(true));
        })
        .unwrap();
        shot(&mut cx, "viewer-chart");
        cx.update_window(handle.into(), |_, window, cx| {
            window.press("left", cx);
            window.render_frame(cx);
            window.double_click("image-stage", cx);
        })
        .unwrap();
        settle(&mut cx);
        shot(&mut cx, "viewer-screenshot-actual-size");
        cx.update_window(handle.into(), |_, window, cx| {
            window.press("right", cx);
            window.press("right", cx);
        })
        .unwrap();
        settle(&mut cx);
        shot(&mut cx, "viewer-mermaid");
    }
}

const MARKDOWN_FIXTURE: &str = r#"# Quarterly report

Some **bold**, *italic*, ~~struck~~ and `inline code`, a link to https://example.com
and inline math $e^{i\pi} + 1 = 0$ next to a price of $5 and $10.

- [x] Done task
- [ ] Open task

| Metric | Q1 | Q2 |
|:-------|---:|---:|
| Users  | 10 | 25 |
| Churn  | 3% | 2% |

```rust
fn main() {
    println!("Hello, {}!", "world");
}
```

$$
\int_0^1 x^2\,dx = \frac{1}{3}
$$

```mermaid
flowchart LR
    A[Plan] --> B{Approved?}
    B -->|Yes| C[Implement]
    B -->|No| A
    C --> D[Merge]
```

```mermaid
sequenceDiagram
    Alice->>Bob: Hello Bob
    Bob-->>Alice: Hi Alice
```

> A quote with a footnote.[^1]

[^1]: The footnote.
"#;

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/find-ui-test"]
fn find_ui_preview() {
    use crate::{
        session::Session,
        store::{self, ChatItem},
    };
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/find-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Find preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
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
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1000.), px(760.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let session = cx.new(|cx| Session::new(record, cx));
                    w._subscriptions
                        .extend(Workspace::watch_session(&session, window, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_open = false;
                    cx.notify();
                });
                parts = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = parts.unwrap();
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..6 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        cx.update(|cx| {
            cx.bind_keys([
                crate::key_binding(cx, crate::FIND_KEY, crate::FindInConversation, None),
                crate::key_binding(cx, crate::FIND_NEXT_KEY, crate::FindNext, None),
                crate::key_binding(cx, crate::FIND_PREVIOUS_KEY, crate::FindPrevious, None),
            ]);
            super::register_find_actions(handle.into(), workspace.downgrade(), cx);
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
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/transcript-motion-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Motion".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        Theme::change(ThemeMode::Light, None, cx);
    });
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
    let handle = cx
        .open_window(size(px(1000.), px(760.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                w.sessions.push(session.clone());
                w.active = Some(session.clone());
                w.settings.active_board = None;
                w.settings.canvas_open = false;
                cx.notify();
            });
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let draw = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    };
    // As the next animation frame would, `by` ms on.
    let frame = |cx: &mut HeadlessAppContext, by: u64| {
        cx.advance_clock(Duration::from_millis(by));
        cx.update(|cx| session.update(cx, |_, cx| cx.notify()));
        draw(cx);
    };
    let shoot = |cx: &mut HeadlessAppContext, name: &str| {
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("{name}.png")))
            .unwrap();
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

/// A Diff tab on a checkout with staged, unstaged and untracked changes, in
/// both appearances; an edit shows up on the next poll.
#[test]
#[ignore = "requires Vulkan; runs git and writes screenshots under target/diff-test"]
fn diff_preview() {
    use crate::{canvas::CanvasTool, git::git, session::Session, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/diff-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("checkout");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "T"],
        &["config", "commit.gpgsign", "false"],
    ] {
        git(&checkout, args).unwrap();
    }
    let main_rs: String = (1..=40)
        .map(|n| format!("fn step_{n}() -> u32 {{\n    {n}\n}}\n"))
        .collect();
    std::fs::write(checkout.join("src/main.rs"), &main_rs).unwrap();
    std::fs::write(checkout.join("old.txt"), "going away\n").unwrap();
    std::fs::write(checkout.join("README.md"), "# Preview\n\nSome text.\n").unwrap();
    git(&checkout, &["add", "."]).unwrap();
    git(&checkout, &["commit", "-q", "-m", "init"]).unwrap();
    std::fs::write(
        checkout.join("src/main.rs"),
        main_rs
            .replace(
                "fn step_2() -> u32 {\n    2",
                "fn step_2() -> u32 {\n    // Doubled.\n    4",
            )
            .replace("    30\n", "    \"thirty\".len() as u32\n"),
    )
    .unwrap();
    std::fs::remove_file(checkout.join("old.txt")).unwrap();
    std::fs::write(checkout.join("src/lib.rs"), "pub mod staged;\n").unwrap();
    git(&checkout, &["add", "src/lib.rs"]).unwrap();
    std::fs::write(checkout.join("notes.md"), "# New\n\n- untracked\n").unwrap();
    std::fs::write(checkout.join("logo.bin"), [0u8, 1, 2, 3]).unwrap();

    let project = store::ProjectRecord::new("Diff preview".into(), checkout.clone());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(820.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let mut record =
                        store::SessionRecord::new(&project, store::AgentSetup::default());
                    record.project_orchestrator = true;
                    record.title = "Orchestrator".into();
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_tabs.clear();
                    w.settings.canvas_open = true;
                    w.settings.canvas_width = Some(620.);
                    cx.notify();
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        // git runs on real threads: give it wall-clock time.
        let settle = |cx: &mut HeadlessAppContext, rounds: usize| {
            for _ in 0..rounds {
                std::thread::sleep(Duration::from_millis(50));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(150));
            }
        };
        let files = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                let (viewer, _) = w.diff_viewers.values().next().expect("a diff is open");
                viewer.read(cx).file_paths()
            })
        };

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-empty-Diff", cx);
        })
        .unwrap();
        settle(&mut cx, 20);
        let tabs = cx.update(|cx| workspace.read(cx).settings.canvas_tabs[&project.id].clone());
        assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Diff);
        assert_eq!(
            tabs.active_tab().unwrap().path.as_deref(),
            Some(checkout.as_path())
        );
        assert_eq!(
            files(&mut cx),
            [
                "logo.bin",
                "notes.md",
                "old.txt",
                "src/lib.rs",
                "src/main.rs"
            ]
        );
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("diff-{appearance}.png")))
            .unwrap();

        std::fs::write(checkout.join("later.txt"), "added while shown\n").unwrap();
        settle(&mut cx, 30);
        assert!(files(&mut cx).contains(&"later.txt".to_string()));
        std::fs::remove_file(checkout.join("later.txt")).unwrap();
    }
}

/// A Files tab on a checkout with a change, an untracked file and an ignored
/// folder, in both appearances; a file written meanwhile shows up on the next
/// poll.
#[test]
#[ignore = "requires Vulkan; runs git and writes screenshots under target/files-test"]
fn files_preview() {
    use crate::{canvas::CanvasTool, git::git, session::Session, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/files-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("checkout");
    std::fs::create_dir_all(checkout.join("src/canvas")).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "T"],
        &["config", "commit.gpgsign", "false"],
    ] {
        git(&checkout, args).unwrap();
    }
    std::fs::write(checkout.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(checkout.join("src/canvas/files.rs"), "// Files\n").unwrap();
    std::fs::write(checkout.join("README.md"), "# Preview\n").unwrap();
    std::fs::write(checkout.join(".gitignore"), "target/\n").unwrap();
    git(&checkout, &["add", "."]).unwrap();
    git(&checkout, &["commit", "-q", "-m", "init"]).unwrap();
    std::fs::write(checkout.join("src/main.rs"), "fn main() { run() }\n").unwrap();
    std::fs::write(checkout.join("notes.md"), "# New\n").unwrap();
    std::fs::create_dir_all(checkout.join("target/debug")).unwrap();
    std::fs::write(checkout.join("target/debug/girard"), "").unwrap();

    let project = store::ProjectRecord::new("Files preview".into(), checkout.clone());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(820.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let mut record =
                        store::SessionRecord::new(&project, store::AgentSetup::default());
                    record.project_orchestrator = true;
                    record.title = "Orchestrator".into();
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_tabs.clear();
                    w.settings.canvas_open = true;
                    w.settings.canvas_width = Some(520.);
                    cx.notify();
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        // git runs on real threads: give it wall-clock time.
        let settle = |cx: &mut HeadlessAppContext, rounds: usize| {
            for _ in 0..rounds {
                std::thread::sleep(Duration::from_millis(50));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(150));
            }
        };
        let explorer = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                w.file_explorers
                    .values()
                    .next()
                    .expect("a file explorer is open")
                    .view
                    .clone()
            })
        };
        let rows = |cx: &mut HeadlessAppContext| {
            let explorer = explorer(cx);
            cx.update(|cx| explorer.read(cx).row_summary())
        };
        let row = |name: &str, status: Option<&'static str>, ignored: bool| {
            (name.to_string(), status, ignored)
        };

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-empty-Files", cx);
        })
        .unwrap();
        settle(&mut cx, 20);
        let tabs = cx.update(|cx| workspace.read(cx).settings.canvas_tabs[&project.id].clone());
        assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Files);
        assert_eq!(
            tabs.active_tab().unwrap().path.as_deref(),
            Some(checkout.as_path())
        );
        assert_eq!(
            rows(&mut cx),
            [
                row("src/", None, false),
                row("target/", None, true),
                row(".gitignore", None, false),
                row("notes.md", Some("U"), false),
                row("README.md", None, false),
            ]
        );

        let view = explorer(&mut cx);
        cx.update(|cx| {
            view.update(cx, |e, cx| {
                e.toggle_folder(&checkout.join("src"), cx);
                e.toggle_folder(&checkout.join("src/canvas"), cx);
            })
        });
        settle(&mut cx, 10);
        assert_eq!(
            rows(&mut cx)[..4],
            [
                row("src/", None, false),
                row("src/canvas/", None, false),
                row("src/canvas/files.rs", None, false),
                row("src/main.rs", Some("M"), false),
            ]
        );
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("files-{appearance}.png")))
            .unwrap();

        std::fs::write(checkout.join("src/later.rs"), "// added while shown\n").unwrap();
        settle(&mut cx, 30);
        assert!(rows(&mut cx).contains(&row("src/later.rs", Some("U"), false)));
        std::fs::remove_file(checkout.join("src/later.rs")).unwrap();
    }
}

/// The task list above the composer, collapsed and expanded, in both
/// appearances; the navigation keys move between the project's sessions.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/todos-ui-test"]
fn todos_ui_preview() {
    use crate::{
        session::Session,
        store::{self, ChatItem},
    };
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/todos-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Todos preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let now = chrono::Utc::now();
        let records: Vec<_> = ["Orchestrator", "Older ticket", "Newer ticket"]
            .into_iter()
            .enumerate()
            .map(|(ix, title)| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.title = title.into();
                record.project_orchestrator = ix == 0;
                record.updated_at = now - chrono::Duration::minutes(10 - ix as i64);
                record
            })
            .collect();
        let mut orchestrator = records[0].clone();
        orchestrator.items = crate::transcript::Transcript::from(vec![
            ChatItem::User {
                text: "Fix the parser and add a test.".into(),
                presentation: None,
                attachments: Vec::new(),
                at: None,
            },
            ChatItem::Tool {
                id: "todo-1".into(),
                name: "TodoWrite".into(),
                input: serde_json::json!({ "todos": [
                    {"content": "Find where the last token is dropped", "status": "completed",
                     "activeForm": "Finding where the last token is dropped"},
                    {"content": "Move the push before the break", "status": "in_progress",
                     "activeForm": "Moving the push before the break"},
                    {"content": "Add a test with a trailing token", "status": "pending",
                     "activeForm": "Adding a test with a trailing token"},
                ]}),
                result: Some(String::new()),
                images: Vec::new(),
                is_error: false,
                nested: false,
                edit: None,
            },
        ]);
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1000.), px(760.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let sessions: Vec<_> = std::iter::once(orchestrator)
                        .chain(records.into_iter().skip(1))
                        .map(|record| cx.new(|cx| Session::new(record, cx)))
                        .collect();
                    for session in &sessions {
                        w._subscriptions
                            .extend(Workspace::watch_session(session, window, cx));
                    }
                    w.sessions.extend(sessions.iter().cloned());
                    w.active = Some(sessions[0].clone());
                    w.settings.active_board = None;
                    w.settings.canvas_open = false;
                    cx.notify();
                });
                parts = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = parts.unwrap();
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..6 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        shot(&mut cx, "todos-collapsed");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let id = w.active.as_ref().unwrap().read(cx).id().to_string();
                w.todos_expanded.insert(id);
                cx.notify();
            })
        });
        shot(&mut cx, "todos-expanded");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let tabs = w
                    .settings
                    .canvas_tabs
                    .entry(project.id.clone())
                    .or_default();
                tabs.ensure(crate::canvas::CanvasTool::Todos);
                let id = tabs.tabs[0].id.clone();
                tabs.select(&id);
                w.settings.canvas_open = true;
                cx.notify();
            })
        });
        shot(&mut cx, "todos-canvas");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.settings.canvas_open = false;
                cx.notify();
            })
        });

        cx.update(|cx| {
            cx.bind_keys(crate::navigation_bindings(cx));
            crate::register_navigation_actions(handle.into(), &workspace.downgrade(), cx);
        });
        let press = |cx: &mut HeadlessAppContext, key: &str| {
            cx.update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    w.composer.update(cx, |c, cx| c.focus(window, cx))
                });
                window
                    .dispatch_keystroke(crate::keystroke(key, cx.platform_info().os).unwrap(), cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        let active = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                w.active.as_ref().unwrap().read(cx).record.title.clone()
            })
        };
        // Orchestrator first, then the most recently updated.
        press(&mut cx, crate::NEXT_SESSION_KEY);
        assert_eq!(active(&mut cx), "Newer ticket");
        press(&mut cx, crate::NEXT_SESSION_ALT_KEY);
        assert_eq!(active(&mut cx), "Older ticket");
        press(&mut cx, crate::NEXT_SESSION_KEY);
        assert_eq!(active(&mut cx), "Orchestrator", "wraps around");
        press(&mut cx, crate::PREVIOUS_SESSION_KEY);
        assert_eq!(active(&mut cx), "Older ticket");
        press(&mut cx, crate::OPEN_SESSION_KEYS[1]);
        assert_eq!(active(&mut cx), "Newer ticket");
        press(&mut cx, crate::OPEN_SESSION_KEYS[8]);
        assert_eq!(active(&mut cx), "Newer ticket", "no ninth session");
        shot(&mut cx, "todos-other-session");
    }
}

/// The Processes tab of a project: a ticket's running and orphaned
/// processes, the rest of the folder's, in both appearances; Kill orphans
/// ends the orphan, and a failed merge's link focuses the ticket.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/processes-ui-test"]
fn processes_preview() {
    use crate::canvas::CanvasTool;
    use crate::processes::{GroupKey, SESSION_VAR, TICKET_VAR};
    use crate::{kanban::Ticket, session::Session, store};
    use std::process::{Command, Stdio};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/processes-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let folder = temp.path().join("repo");
    std::fs::create_dir_all(&folder).unwrap();
    let project = store::ProjectRecord::new("Processes preview".into(), folder.clone());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut ticket = Ticket::new(
        &project,
        "Add a processes tool".into(),
        "Prompt".into(),
        store::AgentSetup::default(),
    );
    ticket.stage = crate::kanban::Stage::Merge;
    std::fs::create_dir_all(ticket.worktree.join("web")).unwrap();
    ticket.error = Some(format!(
        "{}: sleep. Stop them in Processes, then retry",
        crate::kanban::hooks::PROCESSES_RUNNING
    ));

    // The ticket's dev server, still below "Girard" (this test).
    let mut server = Command::new("sleep")
        .arg("300")
        .current_dir(ticket.worktree.join("web"))
        .env(SESSION_VAR, &ticket.session_id)
        .spawn()
        .unwrap();
    // A watcher whose shell exited: adopted by init, so an orphan.
    let spawned = Command::new("sh")
        .args(["-c", "sleep 300 >/dev/null 2>&1 & echo $!"])
        .current_dir(&ticket.worktree)
        .env(TICKET_VAR, &ticket.id)
        .stderr(Stdio::null())
        .output()
        .unwrap();
    let orphan: u32 = String::from_utf8(spawned.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The user's own process in the project folder.
    let mut editor = Command::new("sleep")
        .arg("300")
        .current_dir(&folder)
        .spawn()
        .unwrap();
    // A watcher script with two children, so the ticket shows a tree.
    let mut watcher = Command::new("sh")
        .args(["-c", "sleep 300 & sleep 300 & wait"])
        .current_dir(ticket.worktree.join("web"))
        .env(TICKET_VAR, &ticket.id)
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));

    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.id = ticket.session_id.clone();
        record.title = ticket.title.clone();
        record.cwd = ticket.worktree.clone();
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1400.), px(820.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session);
                    w.workflow.tickets = vec![ticket.clone()];
                    w.settings.active_board = Some(project.id.clone());
                    w.settings.canvas_width = Some(700.);
                    cx.notify();
                });
                parts = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = parts.unwrap();
        let settle = |cx: &mut HeadlessAppContext| {
            for _ in 0..6 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
        };
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            settle(cx);
            let shot = cx.capture_screenshot(handle.into()).unwrap();
            shot.save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
            shot
        };
        let view = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                w.processes.values().next().cloned()
            })
        };

        // The failed merge's link opens the tab on the ticket.
        cx.update(|cx| workspace.update(cx, |w, cx| w.show_ticket_processes(&ticket.id, cx)));
        let canvas = shot(&mut cx, "processes");
        assert_canvas_drawn(&canvas, "Processes");
        cx.update(|cx| {
            let w = workspace.read(cx);
            let tabs = &w.settings.canvas_tabs[&project.id];
            assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Processes);
        });
        let list = view(&mut cx).expect("the Processes tab is drawn");
        let groups = cx.update(|cx| {
            let list = list.read(cx);
            assert_eq!(list.focused(), Some(&GroupKey::Ticket(ticket.id.clone())));
            list.groups().unwrap().to_vec()
        });
        let rows = |key: &GroupKey| -> Vec<(u32, bool)> {
            groups
                .iter()
                .find(|g| &g.key == key)
                .map(|g| g.rows.iter().map(|r| (r.info.pid, r.orphan)).collect())
                .unwrap_or_default()
        };
        let in_ticket = rows(&GroupKey::Ticket(ticket.id.clone()));
        assert!(in_ticket.contains(&(server.id(), false)), "{groups:#?}");
        assert!(in_ticket.contains(&(orphan, true)), "{groups:#?}");
        assert!(rows(&GroupKey::Folder).contains(&(editor.id(), false)));
        let watched: Vec<usize> = groups
            .iter()
            .flat_map(|g| &g.rows)
            .filter(|r| r.info.parent == Some(watcher.id()))
            .map(|r| r.depth)
            .collect();
        assert_eq!(watched, [1, 1], "{groups:#?}");

        // Folding the watcher hides its children; unfolding brings them back.
        let fold = gpui_kit::SharedString::from(format!("processes-fold-{}", watcher.id()));
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(fold.clone(), cx)
        })
        .unwrap();
        shot(&mut cx, "processes-folded");
        assert!(cx.update(|cx| list.read(cx).is_folded(watcher.id())));
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(fold.clone(), cx)
        })
        .unwrap();
        settle(&mut cx);
        assert!(!cx.update(|cx| list.read(cx).is_folded(watcher.id())));

        if appearance == "dark" {
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("processes-kill-orphans", cx)
            })
            .unwrap();
            shot(&mut cx, "processes-confirm");
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("confirm-ok", cx)
            })
            .unwrap();
            // The kill runs on a real thread, then the list reloads.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                settle(&mut cx);
                let orphans = cx.update(|cx| {
                    list.read(cx)
                        .groups()
                        .unwrap()
                        .iter()
                        .flat_map(|g| &g.rows)
                        .filter(|r| r.orphan)
                        .count()
                });
                if orphans == 0 {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the orphan is still listed"
                );
                std::thread::sleep(Duration::from_millis(100));
            }
            shot(&mut cx, "processes-killed");
            // SAFETY: signal 0 only checks the pid.
            assert_ne!(
                unsafe { libc::kill(orphan as i32, 0) },
                0,
                "orphan still runs"
            );
        }
    }
    for child in [&mut server, &mut editor] {
        child.kill().unwrap();
        child.wait().unwrap();
    }
    let tree: Vec<crate::processes::Target> =
        crate::processes::in_dir(&ticket.worktree.join("web"))
            .iter()
            .filter(|p| p.pid == watcher.id() || p.parent == Some(watcher.id()))
            .map(crate::processes::Target::from)
            .collect();
    crate::processes::kill(&tree);
    watcher.wait().unwrap();
}

/// The command palette: recent targets first, a fuzzy query, Enter to open a
/// ticket's session or a To Do ticket's form, Esc to close; in both
/// appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/palette-ui-test"]
fn palette_ui_preview() {
    use crate::{
        kanban::{Stage, Ticket},
        session::Session,
        store,
    };
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/palette-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        // Each appearance starts from empty data, so restored tickets don't double up.
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let girard = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
        let atlas = store::ProjectRecord::new("Atlas".into(), temp.path().join("atlas"));
        store::save_projects(&[girard.clone(), atlas.clone()]).unwrap();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1100.), px(720.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let mut started = Ticket::new(
                        &girard,
                        "Fix the login bug".into(),
                        "Prompt".into(),
                        store::AgentSetup::default(),
                    );
                    started.stage = Stage::InProgress;
                    let mut record =
                        store::SessionRecord::new(&girard, store::AgentSetup::default());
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
                    let mut orchestrator =
                        store::SessionRecord::new(&girard, store::AgentSetup::default());
                    orchestrator.project_orchestrator = true;
                    orchestrator.title = "Orchestrator".into();
                    for record in [record, orchestrator] {
                        let session = cx.new(|cx| Session::new(record, cx));
                        w._subscriptions
                            .extend(Workspace::watch_session(&session, window, cx));
                        w.sessions.push(session.clone());
                        w.active = Some(session);
                    }
                    w.settings.recent_targets = vec![format!("project:{}", atlas.id)];
                    w.settings.active_board = None;
                    w.settings.canvas_open = false;
                    cx.notify();
                });
                parts = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = parts.unwrap();
        cx.update(|cx| {
            cx.bind_keys(crate::app_bindings(cx));
            crate::register_palette_action(handle.into(), &workspace.downgrade(), cx);
        });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..6 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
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
                w.settings.recent_targets[0],
                format!("ticket:{}", started.id)
            );
            // Opening it brought the panel to its project.
            assert_eq!(
                w.settings.recent_targets[1],
                format!("project:{}", started.project_id)
            );
            assert!(
                w.settings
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
                workspace.read(cx).settings.recent_targets[0],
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
    use crate::{session::Session, store};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = super::OfflineWorkspaces::new();
    let girard = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    let atlas = store::ProjectRecord::new("Atlas".into(), temp.path().join("atlas"));
    store::save_projects(&[girard.clone(), atlas.clone()]).unwrap();
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    let mut parts = None;
    let handle = cx
        .open_window(size(px(1100.), px(720.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let record = store::SessionRecord::new(&girard, store::AgentSetup::default());
                let session = cx.new(|cx| Session::new(record, cx));
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                // Another project was opened last; the keys follow the conversation.
                w.settings.recent_targets = vec![format!("project:{}", atlas.id)];
                w.settings.active_board = None;
                cx.notify();
            });
            parts = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = parts.unwrap();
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
            (settings.sidebar_collapsed, settings.canvas_open)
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
        cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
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

/// Cmd/Ctrl+Shift+Enter moves the conversation's ticket and Cmd/Ctrl+Shift+R
/// opens its code review, except in a focused terminal or web page, whose
/// programs and pages use them themselves.
#[test]
fn the_terminal_and_web_pages_keep_the_ticket_keys() {
    use crate::canvas::{browser, terminal};
    use gpui_kit::KeyContext;
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        // In the app's order: the tools after the app's own keys.
        cx.bind_keys(crate::app_bindings(cx));
        terminal::init(cx, crate::TERMINAL_APP_KEYS);
        browser::init(cx);
        let acts = |key: &str, action: &dyn gpui_kit::Action, contexts: &[&str]| {
            let stack: Vec<KeyContext> = contexts
                .iter()
                .map(|c| KeyContext::parse(c).unwrap())
                .collect();
            let key = crate::keystroke(key, cx.platform_info().os).unwrap();
            let (bindings, _) = cx
                .key_bindings()
                .borrow()
                .bindings_for_input(&[key], &stack);
            bindings
                .first()
                .is_some_and(|b| b.action().partial_eq(action))
        };
        let keys: [(&str, &dyn gpui_kit::Action); 2] = [
            (crate::MOVE_TICKET_KEY, &crate::MoveTicketToNextStage),
            (crate::CODE_REVIEW_KEY, &crate::ToggleCodeReview),
        ];
        for (key, action) in keys {
            assert!(acts(key, action, &["Root"]), "{key}");
            assert!(
                acts(key, action, &["Root", "Input"]),
                "{key}: from the composer"
            );
            assert!(
                !acts(
                    key,
                    action,
                    &["Root", browser::CONTEXT, browser::PAGE_CONTEXT]
                ),
                "{key}"
            );
            // Outside macOS the shell gets Ctrl chords; Cmd never reaches it.
            assert_eq!(
                acts(key, action, &["Root", terminal::CONTEXT]),
                cfg!(target_os = "macos"),
                "{key}"
            );
        }
    });
}

/// Opens a terminal tab in `scope`, focused, whose shell skips the user's own
/// zsh setup: without any, zsh greets new users with programs that ask to
/// make one. `dir` is where it starts and looks for that setup.
fn open_test_terminal(
    w: &mut Workspace,
    scope: &str,
    dir: &std::path::Path,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<Workspace>,
) -> (String, Entity<crate::canvas::terminal::view::TerminalView>) {
    std::fs::write(dir.join(".zshrc"), "").unwrap();
    let tabs = w.settings.canvas_tabs.entry(scope.to_string());
    let id = tabs.or_default().add_terminal(dir.into());
    let env = vec![("ZDOTDIR".into(), dir.to_string_lossy().into_owned())];
    let shell = w.terminal_view_with_env(&id, Some(dir), env, cx);
    window.focus(&gpui_kit::Focusable::focus_handle(&shell, cx), cx);
    cx.notify();
    (id, shell)
}

/// Waits, in the real time its shell runs in, until `done` with `terminal`.
fn wait_for_terminal(
    cx: &mut HeadlessAppContext,
    terminal: &Entity<crate::canvas::terminal::view::TerminalView>,
    done: impl Fn(&crate::canvas::terminal::view::TerminalView) -> bool,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !cx.update(|cx| done(terminal.read(cx))) {
        let screen = cx.update(|cx| terminal.read(cx).screen_text());
        assert!(std::time::Instant::now() < deadline, "{screen}");
        std::thread::sleep(Duration::from_millis(10));
        cx.run_until_parked();
    }
}

/// Cmd/Ctrl+W closes the canvas's shown tab while focus is in the canvas, a
/// terminal's included, keeps focus there for the next press and hides the
/// empty canvas. Needs no renderer, so it runs with the default tests.
#[test]
fn the_canvas_closes_its_tab_from_the_keyboard() {
    use super::canvas_panel::{MenuRow, tab_menu_rows};
    use crate::{canvas::CanvasTool, session::Session, store};
    use gpui_kit::{MouseButton, Pixels, Point};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = super::OfflineWorkspaces::new();
    let folder = temp.path().join("girard");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("notes.txt");
    std::fs::write(&file, "One\n").unwrap();
    let project = store::ProjectRecord::new("Girard".into(), folder.clone());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        crate::code_editor::init(cx);
        crate::canvas::terminal::font::init(cx);
        cx.bind_keys(crate::app_bindings(cx));
        crate::canvas::terminal::init(cx, crate::TERMINAL_APP_KEYS);
        crate::canvas::browser::init(cx);
    });
    let (mut parts, mut diff, mut editor) = (None, None, None);
    let handle = cx
        .open_window(size(px(1600.), px(720.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let record = store::SessionRecord::new(&project, store::AgentSetup::default());
                let session = cx.new(|cx| Session::new(record, cx));
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
                w.settings.canvas_open = true;
                // Room for every tab in the strip.
                w.settings.canvas_width = Some(700.);
                w.settings.canvas_tabs.clear();
                let tabs = w
                    .settings
                    .canvas_tabs
                    .entry(project.id.clone())
                    .or_default();
                tabs.add(CanvasTool::Todos);
                editor = Some(tabs.open_file(CanvasTool::Editor, file.clone()));
                diff = Some(tabs.add_at(CanvasTool::Diff, folder.clone()));
                cx.notify();
            });
            parts = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let (workspace, diff, editor) = (parts.unwrap(), diff.unwrap(), editor.unwrap());
    let draw = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    };
    let press = |cx: &mut HeadlessAppContext| {
        draw(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            let key = crate::keystroke(crate::CLOSE_CANVAS_TAB_KEY, cx.platform_info().os);
            window.dispatch_keystroke(key.unwrap(), cx);
        })
        .unwrap();
        draw(cx);
    };
    let click = |cx: &mut HeadlessAppContext, id: String| {
        draw(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(gpui_kit::ElementId::Name(id.into()), cx)
        })
        .unwrap();
        draw(cx);
    };
    let press_at = |cx: &mut HeadlessAppContext, position: Point<Pixels>, button: MouseButton| {
        cx.update_window(handle.into(), |_, window, cx| {
            let modifiers = gpui_kit::Modifiers::default();
            for input in [
                gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position,
                    pressed_button: None,
                    modifiers,
                }),
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }),
                gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count: 1,
                }),
            ] {
                window.dispatch_event(input, cx);
            }
        })
        .unwrap();
        draw(cx);
    };
    let bounds = |cx: &mut HeadlessAppContext, id: String| {
        draw(cx);
        cx.update_window(handle.into(), |_, window, _| {
            window.find(gpui_kit::ElementId::Name(id.into())).bounds()
        })
        .unwrap()
    };
    // On the tab itself, beside its ×.
    let press_tab = |cx: &mut HeadlessAppContext, id: &str, button: MouseButton| {
        let close = bounds(cx, format!("canvas-close-{id}"));
        let at = gpui_kit::point(close.left() - px(24.), close.center().y);
        press_at(cx, at, button);
    };
    // Below the tab strip, on what the tab shows.
    let click_body = |cx: &mut HeadlessAppContext| {
        let toggle = bounds(cx, "canvas-toggle".into());
        let at = gpui_kit::point(toggle.left(), toggle.bottom() + px(300.));
        press_at(cx, at, MouseButton::Left);
    };
    let focus_composer = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| w.focus_composer(window, cx))
        })
        .unwrap();
        draw(cx);
    };
    let composing = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            let composer = workspace.read(cx).composer.clone();
            gpui_kit::Focusable::focus_handle(&composer, cx).is_focused(window)
        })
        .unwrap()
    };
    let open_terminal = |cx: &mut HeadlessAppContext| {
        let (id, shell) = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    open_test_terminal(w, &project.id, temp.path(), window, cx)
                })
            })
            .unwrap();
        // At its prompt it runs nothing that closing would ask about.
        wait_for_terminal(cx, &shell, |t| {
            !t.screen_text().trim().is_empty() && !t.runs_program()
        });
        id
    };
    let tools = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let tabs = workspace.read(cx).settings.canvas_tabs.get(&project.id);
            tabs.map_or(Vec::new(), |t| t.tabs.iter().map(|t| t.tool).collect())
        })
    };
    // Whether focus is in the canvas, and on the canvas itself.
    let focus = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            let canvas = workspace.read(cx).canvas_focus.clone();
            (
                canvas.contains_focused(window, cx),
                canvas.is_focused(window),
            )
        })
        .unwrap()
    };

    let all = [CanvasTool::Todos, CanvasTool::Editor, CanvasTool::Diff];

    // The message box keeps the key from the canvas.
    draw(&mut cx);
    focus_composer(&mut cx);
    press(&mut cx);
    assert_eq!(tools(&mut cx), all);
    assert_eq!(focus(&mut cx), (false, false));

    // A focused shell's tab closes; the canvas keeps focus.
    open_terminal(&mut cx);
    draw(&mut cx);
    assert_eq!(focus(&mut cx), (true, false), "the terminal has focus");
    press(&mut cx);
    assert_eq!(tools(&mut cx), all);
    assert_eq!(focus(&mut cx), (true, true));

    // The tab's menu hands focus back to the shell as it closes it.
    let terminal = open_terminal(&mut cx);
    press_tab(&mut cx, &terminal, MouseButton::Right);
    let rows = cx.update(|cx| {
        let tabs = &workspace.read(cx).settings.canvas_tabs[&project.id].tabs;
        tab_menu_rows(tabs.iter().find(|t| t.id == terminal).unwrap())
    });
    cx.update_window(handle.into(), |_, window, cx| {
        let close = rows.iter().position(|row| *row == MenuRow::Close).unwrap();
        window.within("popup-menu").click(close, cx);
    })
    .unwrap();
    draw(&mut cx);
    assert_eq!(tools(&mut cx), all);
    assert_eq!(focus(&mut cx), (true, true));

    // So does switching away from it, and the tab strip takes none from the
    // message box; what the tab shows does.
    let terminal = open_terminal(&mut cx);
    draw(&mut cx);
    press_tab(&mut cx, &terminal, MouseButton::Left);
    assert_eq!(focus(&mut cx), (true, false), "still in the shell");
    press_tab(&mut cx, &diff, MouseButton::Left);
    assert_eq!(focus(&mut cx), (true, true));
    click(&mut cx, format!("canvas-close-{terminal}"));
    focus_composer(&mut cx);
    press_tab(&mut cx, &editor, MouseButton::Left);
    press_tab(&mut cx, &diff, MouseButton::Left);
    let handle_at = bounds(&mut cx, "canvas-resize".into()).center();
    press_at(&mut cx, handle_at, MouseButton::Left);
    assert!(composing(&mut cx));
    click_body(&mut cx);
    assert_eq!(focus(&mut cx), (true, true));
    press(&mut cx);
    assert_eq!(tools(&mut cx), [CanvasTool::Todos, CanvasTool::Editor]);

    // Unsaved edits ask first, with the cursor still in them, and Cancel
    // leaves focus where it was.
    press_tab(&mut cx, &editor, MouseButton::Left);
    cx.update_window(handle.into(), |_, window, cx| {
        let editor = workspace.read(cx).file_editors[&editor].clone();
        editor.update(cx, |editor, cx| editor.preview_edit("Two\n", window, cx));
    })
    .unwrap();
    focus_composer(&mut cx);
    click(&mut cx, format!("canvas-close-{editor}"));
    click(&mut cx, "file-editor-close-cancel".into());
    assert!(composing(&mut cx));
    click_body(&mut cx);
    assert_eq!(focus(&mut cx), (true, false), "the editor has focus");
    press(&mut cx);
    assert_eq!(tools(&mut cx), [CanvasTool::Todos, CanvasTool::Editor]);
    assert_eq!(focus(&mut cx), (true, false), "asking leaves it there");
    click(&mut cx, "file-editor-close-discard".into());
    assert_eq!(tools(&mut cx), [CanvasTool::Todos]);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "One\n");
    assert_eq!(focus(&mut cx), (true, true));

    // With no tab left it hides the canvas, for the message box.
    let canvas_open =
        |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).settings.canvas_open);
    press(&mut cx);
    assert!(tools(&mut cx).is_empty());
    assert!(canvas_open(&mut cx));
    press(&mut cx);
    assert!(!canvas_open(&mut cx));
    assert!(composing(&mut cx));
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| w.reopen_canvas_tab(window, cx));
    })
    .unwrap();
    assert_eq!(tools(&mut cx), [CanvasTool::Todos]);

    // Beside a board there's no message box: focus goes, rather than stay on
    // what's no longer there.
    cx.update_window(handle.into(), |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.open_board(&project.id, cx);
            w.toggle_canvas(cx);
            let canvas = w.canvas_focus.clone();
            window.focus(&canvas, cx);
        });
    })
    .unwrap();
    press(&mut cx);
    assert_eq!(focus(&mut cx), (true, true));
    press(&mut cx);
    assert!(!canvas_open(&mut cx));
    cx.update_window(handle.into(), |_, window, cx| {
        assert!(window.focused(cx).is_none());
    })
    .unwrap();
}

/// Cmd/Ctrl+W asks before it stops what a terminal runs: the key may have been
/// meant for the program.
#[cfg(unix)]
#[test]
fn the_close_key_asks_before_stopping_a_program() {
    use crate::store;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = super::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
        crate::canvas::terminal::font::init(cx);
        cx.bind_keys(crate::app_bindings(cx));
        crate::canvas::terminal::init(cx, crate::TERMINAL_APP_KEYS);
    });
    let (mut parts, mut terminal) = (None, None);
    let handle = cx
        .open_window(size(px(1100.), px(720.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                w.settings.active_board = Some(project.id.clone());
                w.settings.canvas_open = true;
                w.settings.canvas_tabs.clear();
                let opened = open_test_terminal(w, &project.id, temp.path(), window, cx);
                terminal = Some(opened.1);
            });
            parts = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let (workspace, terminal) = (parts.unwrap(), terminal.unwrap());
    let press = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let key = crate::keystroke(crate::CLOSE_CANVAS_TAB_KEY, cx.platform_info().os);
            window.dispatch_keystroke(key.unwrap(), cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    let answer = |cx: &mut HeadlessAppContext, button: &'static str| {
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(window.has_active_dialog(cx));
            window.render_frame(cx);
            window.click(button, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let w = workspace.read(cx);
            (
                w.terminals.len(),
                w.canvas_focus.contains_focused(window, cx),
                w.canvas_focus.is_focused(window),
            )
        })
        .unwrap()
    };
    cx.update(|cx| terminal.update(cx, |t, _| t.run_command("sleep 60")));
    wait_for_terminal(&mut cx, &terminal, |t| t.runs_program());
    press(&mut cx);
    assert_eq!(answer(&mut cx, "confirm-cancel"), (1, true, false));
    press(&mut cx);
    assert_eq!(answer(&mut cx, "confirm-ok"), (0, true, true));
}

/// Cmd/Ctrl+W is the canvas's wherever focus is in it, a terminal or web page
/// included, and nobody's outside it.
#[test]
fn every_canvas_tool_leaves_the_close_key_to_the_canvas() {
    use crate::canvas::{self, browser, terminal};
    use gpui_kit::KeyContext;
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::code_editor::init(cx);
        // In the app's order: the tools after the app's own keys.
        cx.bind_keys(crate::app_bindings(cx));
        terminal::init(cx, crate::TERMINAL_APP_KEYS);
        browser::init(cx);
        let closes = |contexts: &[&str]| {
            let stack: Vec<KeyContext> = contexts
                .iter()
                .map(|c| KeyContext::parse(c).unwrap())
                .collect();
            let key = crate::keystroke(crate::CLOSE_CANVAS_TAB_KEY, cx.platform_info().os).unwrap();
            let (bindings, _) = cx
                .key_bindings()
                .borrow()
                .bindings_for_input(&[key], &stack);
            bindings
                .first()
                .is_some_and(|b| b.action().partial_eq(&crate::CloseCanvasTab))
        };
        let canvas = canvas::CONTEXT;
        assert!(closes(&["Root", canvas]));
        assert!(closes(&["Root", canvas, terminal::CONTEXT]));
        assert!(closes(&[
            "Root",
            canvas,
            browser::CONTEXT,
            browser::PAGE_CONTEXT
        ]));
        assert!(closes(&[
            "Root",
            canvas,
            crate::code_editor::CONTEXT,
            "Input"
        ]));
        assert!(!closes(&["Root", "Input"]), "from the composer");
    });
}

/// A ticket's steps and moves in its conversation's toolbar, in both appearances: an
/// implementation ready to move on, a plan waiting for approval, and a review
/// with findings to fix.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/ticket-strip-test"]
fn ticket_strip_preview() {
    use crate::kanban::{Review, ReviewStatus, Stage, Ticket};
    use crate::store;
    let output = design::preview_output("ticket-strip-test");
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
        let mut cx = design::preview_cx(mode);
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1100.), px(360.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    w.hub
                        .update(cx, |h, _| h.seed_usage_preview(providers::CHATGPT_ID))
                });
                parts = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = parts.unwrap();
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
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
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
    let _offline = super::OfflineWorkspaces::new();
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
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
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
        .unwrap();
    let workspace = parts.unwrap();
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
    let _offline = super::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let (ticket, reviewer) = ticket_under_review(&project);
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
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
        .unwrap();
    let workspace = parts.unwrap();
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
    let _offline = super::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let (ticket, reviewer) = ticket_under_review(&project);
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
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
        .unwrap();
    let workspace = parts.unwrap();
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
    let output = design::preview_output("review-link-test");
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let _offline = super::OfflineWorkspaces::new();
        let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let (ticket, reviewer) = ticket_under_review(&project);
        let mut cx = design::preview_cx(mode);
        for (pane, width) in [("", 1100.), ("-narrow", 700.)] {
            let mut parts = None;
            let handle = cx
                .open_window(size(px(width), px(480.)), |window, cx| {
                    let view = cx.new(|cx| Workspace::new(window, cx));
                    view.update(cx, |w, cx| {
                        w.hub
                            .update(cx, |h, _| h.seed_usage_preview(providers::CHATGPT_ID))
                    });
                    parts = Some(view.clone());
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let workspace = parts.unwrap();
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
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("{name}{pane}-{appearance}.png")))
                    .unwrap();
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

/// Settings → Agents with agents in sandboxes, and Settings → Sandboxes: a
/// build running with its log, a ready image, the agent form's sandbox
/// picker and the sandbox form with its Dockerfile in the code editor, in
/// both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/container-ui-test"]
fn container_ui_preview() {
    use crate::containers::{
        ContainerRuntime,
        images::{self, ImageInfo, ImageStatus},
        templates,
    };
    use crate::{agents, sandboxes, settings_dialog::SettingsDialog, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/container-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let node_file = templates::default_dockerfile();
    let vm_file =
        "FROM docker.io/library/node:22-bookworm-slim\nRUN npm install -g @openai/codex\n";
    let node = sandboxes::create(
        sandboxes::SandboxConfig {
            name: "Node tools".into(),
            runtime: ContainerRuntime::Container,
            ..Default::default()
        },
        &node_file,
    )
    .unwrap();
    let vm = sandboxes::create(
        sandboxes::SandboxConfig {
            name: "Isolated VM".into(),
            runtime: ContainerRuntime::MicroVm,
            ..Default::default()
        },
        vm_file,
    )
    .unwrap();
    let agent = |name: &str, harness, sandbox: Option<&str>| agents::AgentConfig {
        name: name.into(),
        harness,
        provider: "claude".into(),
        model: "opus".into(),
        effort: None,
        girard_tools: None,
        mcp_servers: None,
        skills: None,
        sandbox: sandbox.map(String::from),
    };
    use agent_core::HarnessKind::{ClaudeCode, Codex};
    let sandboxed = agents::create(agent("Sandboxed", ClaudeCode, Some(&node)), None).unwrap();
    agents::create(agent("Reviewer", Codex, Some(&node)), None).unwrap();
    agents::create(agent("VM worker", Codex, Some(&vm)), None).unwrap();
    agents::create(agent("Local", ClaudeCode, None), None).unwrap();
    let log = "$ podman build --pull=missing -t localhost/girard-sandbox-node-tools:0f3a…\n\
STEP 1/4: FROM docker.io/library/node:22-bookworm-slim\n\
STEP 2/4: RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl git\n\
Get:1 http://deb.debian.org/debian bookworm InRelease [151 kB]\n\
Get:2 http://deb.debian.org/debian bookworm/main amd64 Packages [8792 kB]\n\
Fetched 9198 kB in 2s (4120 kB/s)\n\
Setting up git (1:2.39.5-0+deb12u2) ...\n\
STEP 3/4: RUN npm install -g @anthropic-ai/claude-code @openai/codex @github/copilot\n\
added 3 packages in 6s\n";
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            crate::code_editor::init(cx);
            crate::girard_tools::init(cx);
            Theme::change(mode, None, cx);
            images::hub(cx).update(cx, |hub, _| {
                hub.preview(
                    &node,
                    &node_file,
                    ImageStatus::Building {
                        started: std::time::Instant::now() - Duration::from_secs(42),
                    },
                    log,
                );
                hub.preview(
                    &vm,
                    vm_file,
                    ImageStatus::Ready(ImageInfo {
                        created: chrono::Local::now().timestamp() - 600,
                        size: 812 * 1024 * 1024,
                    }),
                    "Built.\n",
                );
            });
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(900.), px(1000.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let mut dialog = None;
        cx.update_window(handle.into(), |_, window, cx| {
            let view = workspace.update(cx, |w, cx| {
                cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
            });
            view.update(cx, |s, _| s.preview_agents());
            dialog = Some(view.clone());
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .child(view.clone())
            });
        })
        .unwrap();
        let dialog = dialog.unwrap();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..4 {
                cx.advance_clock(Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        shoot(&mut cx, "agents");
        let edit = gpui_kit::SharedString::from(format!("agent-edit-{sandboxed}"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
            window.scroll(
                "agent-icon-choose",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-500.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "agent-isolation");
        let sandboxes = cx
            .update_window(handle.into(), |_, window, cx| {
                let sandboxes = dialog.update(cx, |s, _| s.preview_sandboxes());
                window.render_frame(cx);
                sandboxes
            })
            .unwrap();
        shoot(&mut cx, "sandboxes");
        let edit = gpui_kit::SharedString::from(format!("sandbox-edit-{node}"));
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "sandbox-form");
        // The Dockerfile opens in a window of its own; edits there are the
        // form's, and the window goes with the form.
        let open_dockerfile = |cx: &mut HeadlessAppContext| {
            cx.update_window(handle.into(), |_, window, cx| {
                window.click("sandbox-fold-dockerfile", cx);
                window.render_frame(cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update(|cx| sandboxes.read(cx).preview_dockerfile_window())
                .expect("Edit… opens the Dockerfile's window")
        };
        let dockerfile = open_dockerfile(&mut cx);
        assert_eq!(cx.update(|cx| cx.windows().len()), 2);
        cx.update_window(dockerfile, |_, window, cx| {
            window.render_frame(cx);
            window.press("secondary-a", cx);
            window.input("FROM alpine:3.20\nRUN apk add git\n", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(
            cx.update(|cx| sandboxes.read(cx).preview_dockerfile().map(str::to_string))
                .as_deref(),
            Some("FROM alpine:3.20\nRUN apk add git\n")
        );
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(dockerfile, |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.capture_screenshot(dockerfile)
            .unwrap()
            .save(output.join(format!("sandbox-dockerfile-window-{appearance}.png")))
            .unwrap();
        shoot(&mut cx, "sandbox-form-edited");
        cx.update_window(dockerfile, |_, window, cx| {
            window.click("sandbox-dockerfile-done", cx)
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1, "Done closes it");
        assert_eq!(
            cx.update(|cx| sandboxes.read(cx).preview_dockerfile().map(str::to_string))
                .as_deref(),
            Some("FROM alpine:3.20\nRUN apk add git\n"),
            "the form keeps the edits"
        );
        open_dockerfile(&mut cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("sandbox-cancel", cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1, "Cancel closes it");
        // The form again, as it was saved.
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(edit.clone(), cx);
            window.render_frame(cx);
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                "sandbox-runtime",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-260.))),
                cx,
            );
            window.render_frame(cx);
            // The mounts are one line until they're opened.
            assert!(window.try_find("sandbox-mount-gitconfig").is_none());
            window.click("sandbox-fold-mounts", cx);
            window.render_frame(cx);
            // A mount switched off shows what the agent loses.
            window.click("sandbox-mount-gitconfig", cx);
            window.render_frame(cx);
            window.scroll(
                "sandbox-mount-gitconfig",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-200.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "sandbox-mounts");
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                "sandbox-mount-home",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-900.))),
                cx,
            );
            window.render_frame(cx);
            window.click("sandbox-build-log", cx);
            window.render_frame(cx);
            window.scroll(
                "sandbox-build-log",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-900.))),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        shoot(&mut cx, "sandbox-build-log");
    }
}

/// A code file in the canvas's Editor tab: highlighted, then edited (the
/// tab marks it unsaved), then changed on disk under the edits.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/editor-ui-test"]
fn editor_preview() {
    use crate::{session::Session, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/editor-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Editor preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let file = temp.path().join("Dockerfile");
    let text = crate::containers::templates::default_dockerfile();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        std::fs::write(&file, &text).unwrap();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            crate::code_editor::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1400.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    let record = store::SessionRecord::new(&project, store::AgentSetup::default());
                    let session = cx.new(|cx| Session::new(record, cx));
                    w.sessions.push(session.clone());
                    w.active = Some(session);
                    w.settings.active_board = None;
                    w.settings.canvas_width = Some(760.);
                });
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        let settle = |cx: &mut HeadlessAppContext| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(1100));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
        };
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| {
                assert!(w.open_markdown(project.id.clone(), file.clone(), cx));
                let tabs = &w.settings.canvas_tabs[&project.id].tabs;
                assert_eq!(tabs[0].tool, crate::canvas::CanvasTool::Editor);
            });
        })
        .unwrap();
        settle(&mut cx);
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("editor-{appearance}.png")))
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let editor = workspace
                .read(cx)
                .file_editors
                .values()
                .next()
                .unwrap()
                .clone();
            editor.update(cx, |editor, cx| {
                editor.preview_edit(
                    &format!("{text}\n# Tools the agent needs\nRUN npm install -g pnpm\n"),
                    window,
                    cx,
                )
            });
        })
        .unwrap();
        settle(&mut cx);
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("editor-unsaved-{appearance}.png")))
            .unwrap();
        std::fs::write(&file, format!("{text}\nRUN echo changed by the agent\n")).unwrap();
        settle(&mut cx);
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("editor-conflict-{appearance}.png")))
            .unwrap();
    }
}

/// A session's container cards: a failed build with its log and Retry, and
/// a finished one, in both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/container-card-test"]
fn container_card_preview() {
    use crate::session::Session;
    use crate::store::{
        AgentSetup, ChatItem, ContainerPhase, ProjectRecord, SessionRecord, SetupStatus,
    };
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/container-card-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let handle = cx
            .open_window(size(px(760.), px(620.)), |window, cx| {
                let project = ProjectRecord::new("Test".into(), temp.path().into());
                let mut record = SessionRecord::new(&project, AgentSetup::default());
                let started = chrono::Utc::now() - chrono::Duration::seconds(95);
                record.items.push(ChatItem::ContainerPrep {
                    status: SetupStatus::Done,
                    sandbox: "Node tools".into(),
                    phase: ContainerPhase::Starting,
                    output: "STEP 1/4: FROM docker.io/library/node:22-bookworm-slim\nBuilt localhost/girard-sandbox-node-tools:0f3a.\n".into(),
                    error: None,
                    started_at: started,
                    finished_at: Some(started + chrono::Duration::seconds(48)),
                });
                record.items.push(ChatItem::ContainerPrep {
                    status: SetupStatus::Failed,
                    sandbox: "Node tools".into(),
                    phase: ContainerPhase::Building,
                    output: "STEP 3/4: RUN npm install -g @anthropic-ai/claude-code\nnpm error code E404\nnpm error 404 Not Found - GET https://registry.npmjs.org/@anthropic-ai%2fclaude-cod\n".into(),
                    error: Some("podman build failed with exit code 1".into()),
                    started_at: started + chrono::Duration::seconds(60),
                    finished_at: Some(started + chrono::Duration::seconds(80)),
                });
                let view = cx.new(|cx| Session::new(record, cx));
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(250));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("cards-{appearance}.png")))
            .unwrap();
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/marketplace-ui-test"]
fn marketplace_ui_preview() {
    use crate::marketplace_settings::{Filter, PluginFilter};
    use crate::{marketplace, settings_dialog::SettingsDialog, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/marketplace-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    // A local marketplace: one server added in a click, one asking for a
    // key, one for a path, and one signing in with OAuth.
    let fixture = temp.path().join("marketplace");
    let tile = |color: &str, glyph: &str| {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="5.5" fill="#{color}"/><g fill="#fff">{glyph}</g></svg>"##
        )
    };
    let servers = [
        (
            "playwright",
            r#"{"name":"Playwright","description":"Drive a real browser: open pages, click, fill in forms and read page snapshots.","homepage":"https://github.com/microsoft/playwright-mcp","kind":"stdio","command":"npx","args":["-y","@playwright/mcp@latest"]}"#,
            tile("2EAD33", r#"<path d="M8 5.5v13l10.5-6.5z"/>"#),
        ),
        (
            "brave-search",
            r#"{"name":"Brave Search","description":"Web, news, image and local search with the Brave Search API.","homepage":"https://github.com/brave/brave-search-mcp-server","kind":"stdio","command":"npx","args":["-y","@brave/brave-search-mcp-server"],"secrets":[{"name":"BRAVE_API_KEY","label":"API key","description":"A Brave Search API key. The free plan is enough to start.","link":"https://api-dashboard.search.brave.com/app/keys"}]}"#,
            tile("FB542B", r#"<circle cx="12" cy="12" r="6"/>"#),
        ),
        (
            "sqlite",
            r#"{"name":"SQLite","description":"Query and change a local SQLite database file.","kind":"stdio","command":"uvx","args":["mcp-server-sqlite","--db-path","{db_path}"],"inputs":[{"id":"db_path","label":"Database file","placeholder":"/home/me/data/app.db","description":"The full path of the .db file."}]}"#,
            tile(
                "003B57",
                r#"<rect x="7" y="6" width="10" height="12" rx="2"/>"#,
            ),
        ),
        (
            "linear",
            r#"{"name":"Linear","description":"Find, create and update Linear issues, projects and comments.","homepage":"https://linear.app/docs/mcp","kind":"http","url":"https://mcp.linear.app/mcp","oauth":true}"#,
            tile(
                "5E6AD2",
                r#"<path d="M6 13l5 5H8a2 2 0 0 1-2-2zM6 9l9 9h-2L6 11zM8 6l10 10v-2L10 6z"/>"#,
            ),
        ),
    ];
    for (id, json, icon) in &servers {
        let folder = fixture.join("mcp").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("mcp.json"), json).unwrap();
        std::fs::write(folder.join("icon.svg"), icon).unwrap();
    }
    let entries = marketplace::load(&fixture);
    assert_eq!(entries.len(), servers.len());
    assert!(entries.iter().all(|e| e.icon.is_some()));
    // `MARKETPLACE_URL` shows a real marketplace instead, to check its icons.
    let entries = match std::env::var("MARKETPLACE_URL") {
        Ok(url) => {
            let clone = temp.path().join("real");
            crate::git::git(
                temp.path(),
                &["clone", "--depth", "1", &url, clone.to_str().unwrap()],
            )
            .unwrap();
            marketplace::load(&clone)
        }
        Err(_) => entries,
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            crate::girard_tools::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(900.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let shown = entries.clone();
        let dialog = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                })
            })
            .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            let dialog = dialog.clone();
            dialog.update(cx, |s, cx| {
                s.preview_marketplace(shown, Some("brave-search"), window, cx)
            });
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .child(dialog.clone())
            });
        })
        .unwrap();
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("marketplace-{appearance}.png")))
            .unwrap();
        // The filters keep what they say, alphabetically as the marketplace
        // lists them.
        cx.update(|cx| {
            let market = dialog.read(cx).marketplace();
            for (filter, ids) in [
                (Filter::Ready, vec!["playwright"]),
                (Filter::Local, vec!["brave-search", "playwright", "sqlite"]),
                (Filter::Remote, vec!["linear"]),
                (Filter::Added, vec![]),
            ] {
                market.update(cx, |m, cx| m.set_filter(filter, cx));
                assert_eq!(market.read(cx).shown(cx), ids, "{filter:?}");
            }
        });
        // The plugins: one installed in Claude Code and Codex, whose Codex
        // hooks wait for approval; one not installed, its form open.
        let (plugins, overview) = plugin_fixture(temp.path());
        cx.update_window(handle.into(), |_, window, cx| {
            let market = dialog.read(cx).marketplace();
            market.update(cx, |m, cx| {
                m.preview_plugins(
                    plugins.clone(),
                    overview.clone(),
                    Some("repo-notes"),
                    window,
                    cx,
                )
            });
        })
        .unwrap();
        for _ in 0..4 {
            cx.advance_clock(Duration::from_millis(250));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("marketplace-plugins-{appearance}.png")))
            .unwrap();
        cx.update(|cx| {
            let market = dialog.read(cx).marketplace();
            for (filter, ids) in [
                (PluginFilter::All, vec!["repo-notes", "tokeneconomizer"]),
                (PluginFilter::Installed, vec!["tokeneconomizer"]),
                (
                    PluginFilter::For(agent_core::HarnessKind::Codex),
                    vec!["tokeneconomizer"],
                ),
            ] {
                market.update(cx, |m, cx| m.set_plugin_filter(filter, cx));
                assert_eq!(market.read(cx).shown_plugins(cx), ids, "{filter:?}");
            }
        });
    }
}

/// Two plugins in a marketplace under `root`, and what the CLIs say of them.
fn plugin_fixture(
    root: &std::path::Path,
) -> (
    Vec<crate::marketplace::PluginEntry>,
    crate::plugins::Overview,
) {
    use crate::plugins::{Installed, Overview, PluginHook, Status};
    use agent_core::HarnessKind::*;
    let market = root.join("plugin-market");
    let plugins = [
        (
            "tokeneconomizer",
            r#"{"name":"TokenEconomizer","description":"Cuts agent cost in repositories you work in often: learned repository facts, pruning of unused tools and a guard against failing loops.","homepage":"https://github.com/microsoft/TokenEconomizer","source":"microsoft/TokenEconomizer","harnesses":["claude-code","codex","copilot-cli"],"requires":["python3"],"notes":{"codex":"Approve its hooks; they run from your next session."}}"#,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="96" height="96"><rect width="24" height="24" rx="5.5" fill="#0F8A5F"/><g fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" transform="translate(5 5) scale(0.5833)"><circle cx="8" cy="8" r="6"/><path d="M18.09 10.37A6 6 0 1 1 10.34 18"/><path d="M7 6h1v4"/><path d="m16.71 13.88.7.71-2.82 2.82"/></g></svg>"##,
        ),
        (
            "repo-notes",
            r#"{"name":"Repo Notes","description":"Keeps a running notes file per repository and reads it back at session start.","source":"example/repo-notes","harnesses":["claude-code","copilot-cli"],"requires":["definitely-missing-tool"]}"#,
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="5.5" fill="#7C3AED"/><g fill="#fff"><rect x="7" y="6" width="10" height="12" rx="2"/></g></svg>"##,
        ),
    ];
    for (id, json, icon) in plugins {
        let folder = market.join("plugins").join(id);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("plugin.json"), json).unwrap();
        std::fs::write(folder.join("icon.svg"), icon).unwrap();
    }
    let entries = crate::marketplace::load_plugins(&market);
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().all(|e| e.icon.is_some()));
    let installed = |version: &str| {
        Status::Installed(Installed {
            version: Some(version.into()),
            enabled: true,
        })
    };
    let mut overview = Overview::default();
    overview.status.insert(
        "tokeneconomizer".into(),
        vec![
            (ClaudeCode, installed("0.1.0")),
            (Codex, installed("0.1.0")),
            (CopilotCli, Status::NotInstalled),
        ],
    );
    overview.status.insert(
        "repo-notes".into(),
        vec![
            (ClaudeCode, Status::NotInstalled),
            (CopilotCli, Status::NotInstalled),
        ],
    );
    overview
        .missing
        .insert("repo-notes".into(), vec!["definitely-missing-tool".into()]);
    let hook = |event: &str| PluginHook {
        key: format!("tokeneconomizer@tokeneconomizer:hooks/codex-hooks.json:{event}:0:0"),
        event: event.into(),
        command: r#""${PLUGIN_ROOT:-$CLAUDE_PLUGIN_ROOT}/scripts/te-hook" --host codex"#.into(),
        hash: "sha256:0".into(),
        trusted: false,
    };
    overview.untrusted.insert(
        "tokeneconomizer".into(),
        vec![hook("sessionStart"), hook("postToolUse")],
    );
    (entries, overview)
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/rename-ui-test"]
fn rename_ui_preview() {
    use crate::canvas::file_explorer::FileExplorer;
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let checkout = temp.path().join("girard");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    for file in [
        "code_editor.rs",
        "design.rs",
        "ticket_dialog.rs",
        "titled_doc.rs",
    ] {
        std::fs::write(checkout.join("src").join(file), "").unwrap();
    }
    let mut project = crate::store::ProjectRecord::new("Girard".into(), checkout.clone());
    project.id = "preview-project".into();
    crate::store::save_projects(std::slice::from_ref(&project)).unwrap();
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/rename-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let shoot = |cx: &mut HeadlessAppContext, handle: gpui_kit::AnyWindowHandle, name: &str| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle)
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };

        // A project's name in the sidebar.
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(900.), px(420.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.rename_project("preview-project".into(), window, cx)
            })
        })
        .unwrap();
        shoot(&mut cx, handle.into(), "project");

        // A file's name in the Files tool, its stem selected.
        struct Host(gpui_kit::Entity<FileExplorer>);
        impl gpui_kit::Render for Host {
            fn render(
                &mut self,
                _: &mut gpui_kit::Window,
                cx: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                use gpui_kit::component::ActiveTheme as _;
                use gpui_kit::{ParentElement as _, Styled as _};
                gpui_kit::div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .bg(cx.theme().sidebar)
                    // Cached like the canvas hosts it.
                    .child(
                        self.0
                            .clone()
                            .cached(gpui_kit::StyleRefinement::default().size_full()),
                    )
            }
        }
        let mut explorer = None;
        let handle = cx
            .open_window(size(px(320.), px(260.)), |window, cx| {
                let view = cx.new(|cx| FileExplorer::new(checkout.clone(), cx));
                explorer = Some(view.clone());
                let host = cx.new(|_| Host(view));
                cx.new(|cx| gpui_kit::base::Root::new(host, window, cx))
            })
            .unwrap();
        let explorer = explorer.unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            explorer.update(cx, |e, cx| {
                e.preview_rename(&checkout.join("src/ticket_dialog.rs"), window, cx)
            })
        })
        .unwrap();
        shoot(&mut cx, handle.into(), "file");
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
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/worktree-setup-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let config = crate::store::WorktreeConfig {
        copy: vec![".env*".into(), "/config/local.json".into()],
        setup: "npm ci\ncp \"$GIRARD_MAIN_PATH/.env\" .".into(),
        teardown: "docker compose down".into(),
        ..Default::default()
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1000.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |_, cx| {
                let view = cx.new(|cx| WorktreeSetupDialog::new(config.clone(), &main, window, cx));
                WorktreeSetupDialog::open(view, window, cx);
            })
        })
        .unwrap();
        for _ in 0..3 {
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(250));
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
        }
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("worktree-setup-{appearance}.png")))
            .unwrap();
        // The variable menu lists what each variable holds.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("worktree-setup-variable", cx)
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("worktree-setup-variables-{appearance}.png")))
            .unwrap();
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/settings-ui-test"]
fn settings_ui_preview() {
    use crate::{movable_dialog::MovableDialogExt as _, settings_dialog};
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/settings-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (width, height) in [(1240., 820.), (760., 480.)] {
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                design::init(cx);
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
            let workspace = workspace.unwrap();
            cx.run_until_parked();
            let settings = cx
                .update_window(handle.into(), |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        w.hub.update(cx, |h, cx| {
                            if h.providers().len() < 5 {
                                h.save_endpoint(
                                    None,
                                    "OpenRouter",
                                    "https://openrouter.ai/api/v1",
                                    "",
                                    false,
                                    cx,
                                )
                                .unwrap();
                            }
                            h.seed_providers_preview();
                        });
                        let view = cx.new(|cx| {
                            settings_dialog::SettingsDialog::new(
                                w.hub.clone(),
                                w.mcp.clone(),
                                window,
                                cx,
                            )
                        });
                        let dialog = view.clone();
                        window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                            d.w(design::layout_px(settings_dialog::WIDTH))
                                .child(dialog.clone())
                        });
                        view
                    })
                })
                .unwrap();
            let shoot = |cx: &mut HeadlessAppContext, name: &str| {
                for _ in 0..3 {
                    cx.run_until_parked();
                    cx.advance_clock(Duration::from_millis(250));
                    cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                        .unwrap();
                }
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("{name}-{appearance}-{width}.png")))
                    .unwrap();
            };
            cx.run_until_parked();
            workspace.update(&mut cx, |w, cx| {
                w.hub.update(cx, |h, _| h.seed_providers_preview())
            });
            shoot(&mut cx, "providers");
            // Adding an endpoint opens its form above the list, from a preset.
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click("add-provider", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                let mut menu = window.within("popup-menu");
                assert_eq!(
                    menu.find(0usize).label(),
                    Some("OpenAI-compatible endpoint")
                );
                menu.click(0usize, cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.click(("preset", 0usize), cx);
                assert!(settings.read(cx).endpoint_form_open());
            })
            .unwrap();
            shoot(&mut cx, "endpoint-form");
            // The small window shows too little of the form to reach Cancel.
            if height > 600. {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.click("endpoint-cancel", cx);
                    assert!(!settings.read(cx).endpoint_form_open());
                })
                .unwrap();
            }
            cx.update_window(handle.into(), |_, _, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_harnesses();
                    cx.notify();
                })
            })
            .unwrap();
            shoot(&mut cx, "harnesses");
            cx.update_window(handle.into(), |_, window, cx| {
                // A search narrows the sidebar; Enter opens the first match.
                settings.update(cx, |s, cx| {
                    s.preview_nav_search("font", window, cx);
                    s.open_first_match(cx);
                });
                assert_eq!(settings.read(cx).section(), 8);
                window.render_frame(cx);
            })
            .unwrap();
            shoot(&mut cx, "search");
            // Appearance: a preset recolors every window at once; Custom
            // takes a hex color.
            cx.update_window(handle.into(), |_, window, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_nav_search("accent", window, cx);
                    s.open_first_match(cx);
                });
                assert_eq!(settings.read(cx).section(), 12);
                window.render_frame(cx);
            })
            .unwrap();
            shoot(&mut cx, "appearance");
            // The swatches are below the fold in the small window.
            if height > 600. {
                cx.update_window(handle.into(), |_, window, cx| {
                    window.click("accent-blue", cx);
                    assert_eq!(design::accent(cx).color, 0x0090FF);
                    assert_eq!(
                        design::brand(cx).accent,
                        gpui_kit::Hsla::from(gpui_kit::rgb(0x0090FF))
                    );
                    assert_eq!(
                        gpui_kit::component::ActiveTheme::theme(cx).ring,
                        gpui_kit::Hsla::from(gpui_kit::rgb(0x0090FF))
                    );
                })
                .unwrap();
                shoot(&mut cx, "appearance-blue");
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.click("accent-custom", cx);
                    window.render_frame(cx);
                    settings.update(cx, |s, cx| s.preview_accent_hex("6b4eff", window, cx));
                })
                .unwrap();
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(500));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, _, cx| {
                    assert_eq!(design::accent(cx).color, 0x6B4EFF);
                })
                .unwrap();
                shoot(&mut cx, "appearance-custom");
                cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.click("accent-reset", cx);
                    assert_eq!(design::accent(cx).color, design::ACCENT);
                })
                .unwrap();
            }
            cx.update_window(handle.into(), |_, window, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_nav_search("font", window, cx);
                    s.open_first_match(cx);
                });
            })
            .unwrap();
            // Settings reopens on the section it last showed.
            cx.update_window(handle.into(), |_, window, cx| {
                window.close_dialog(cx);
                let reopened = workspace.update(cx, |w, cx| {
                    cx.new(|cx| {
                        settings_dialog::SettingsDialog::new(
                            w.hub.clone(),
                            w.mcp.clone(),
                            window,
                            cx,
                        )
                    })
                });
                assert_eq!(reopened.read(cx).section(), 8);
            })
            .unwrap();
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/mcp-settings-ui-test"]
fn mcp_settings_ui_preview() {
    use crate::mcp::McpCheck;
    use crate::{movable_dialog::MovableDialogExt as _, settings_dialog};
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    std::fs::create_dir_all(crate::store::data_dir()).unwrap();
    std::fs::write(
        crate::store::data_dir().join("mcp.json"),
        r#"{"servers":[
 {"id":"github","name":"GitHub","kind":"http","url":"https://api.githubcopilot.com/mcp/","oauth":true},
 {"id":"playwright","name":"Playwright","kind":"stdio","command":"npx","args":["-y","@playwright/mcp@latest"]},
 {"id":"postgres","name":"Postgres","kind":"stdio","command":"npx","args":["-y","@modelcontextprotocol/server-postgres","postgresql://localhost/app"]},
 {"id":"context7","name":"Context7","kind":"http","url":"https://mcp.context7.com/mcp"},
 {"id":"linear","name":"Linear","kind":"http","url":"https://mcp.linear.app/mcp","enabled":false}
]}"#,
    )
    .unwrap();
    let tools = |names: &[&str]| {
        McpCheck::Connected(crate::mcp::ServerReport {
            protocol: Some("2025-06-18".into()),
            ..crate::mcp::ServerReport::with_tools(names)
        })
    };
    let offered = |items: &[(&str, &str)]| -> Vec<crate::mcp::Offered> {
        items
            .iter()
            .map(|(name, description)| crate::mcp::Offered {
                name: name.to_string(),
                description: description.to_string(),
            })
            .collect()
    };
    let checks = [
        (
            "playwright",
            tools(&[
                "browser_navigate",
                "browser_click",
                "browser_type",
                "browser_snapshot",
                "browser_take_screenshot",
                "browser_wait_for",
                "browser_tabs",
                "browser_close",
            ]),
        ),
        (
            "postgres",
            McpCheck::Failed(
                "It exited before answering: connection refused (localhost:5432).".into(),
            ),
        ),
        (
            "context7",
            McpCheck::Connected(crate::mcp::ServerReport {
                protocol: Some("2026-07-28".into()),
                modern: true,
                skills: offered(&[
                    (
                        "find-docs",
                        "Looks up current library docs before writing code against them.",
                    ),
                    (
                        "upgrade-guide",
                        "Walks a dependency upgrade through its breaking changes.",
                    ),
                    (
                        "api-examples",
                        "Finds worked examples for an API in its official docs.",
                    ),
                ]),
                prompts: offered(&[("explain-library", "Explains a library from its docs")]),
                tasks: true,
                apps: true,
                ..crate::mcp::ServerReport::with_tools(&["resolve-library-id", "get-library-docs"])
            }),
        ),
    ];
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/mcp-settings-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        workspace.update(&mut cx, |w, cx| {
            w.mcp.update(cx, |m, cx| m.seed_checks_preview(&checks, cx))
        });
        let settings = cx
            .update_window(handle.into(), |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let view = cx.new(|cx| {
                        settings_dialog::SettingsDialog::new(
                            w.hub.clone(),
                            w.mcp.clone(),
                            window,
                            cx,
                        )
                    });
                    view.update(cx, |s, cx| s.preview_mcp(false, window, cx));
                    let dialog = view.clone();
                    window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                        d.w(design::layout_px(settings_dialog::WIDTH))
                            .child(dialog.clone())
                    });
                    view
                })
            })
            .unwrap();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        shoot(&mut cx, "servers");
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("mcp-tab-Skills-context7", cx);
            window.render_frame(cx);
            window.scroll(
                "mcp-tab-Skills-context7",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-600.))),
                cx,
            );
        })
        .unwrap();
        shoot(&mut cx, "servers-skills");
        cx.update_window(handle.into(), |_, window, cx| {
            window.scroll(
                "mcp-tab-Skills-context7",
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(600.))),
                cx,
            );
            window.render_frame(cx);
            // Postgres failed and GitHub isn't signed in: both need you.
            assert!(window.try_find("mcp-recheck-postgres").is_some());
            assert!(window.try_find("mcp-sign-in-github").is_some());
            window.click("mcp-add", cx);
            window.render_frame(cx);
            window.click("mcp-cancel", cx);
            window.render_frame(cx);
            window.click("mcp-add", cx);
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| s.preview_mcp(true, window, cx));
        })
        .unwrap();
        shoot(&mut cx, "add-server");
        let atlassian = crate::server_card::Found {
            from_card: true,
            title: Some("Atlassian Rovo MCP".into()),
            description: Some(
                "Jira, Confluence and Compass: search, read and update issues and pages.".into(),
            ),
            website: Some("https://support.atlassian.com/rovo/".into()),
            protocol: Some("2026-07-28".into()),
            transport: Some("Streamable HTTP".into()),
            oauth: true,
            headers: Vec::new(),
            skills: true,
            tasks: true,
        };
        let crm = crate::server_card::Found {
            from_card: true,
            title: Some("Example CRM".into()),
            description: None,
            website: None,
            protocol: Some("2026-07-28".into()),
            transport: Some("Streamable HTTP".into()),
            oauth: false,
            headers: vec![crate::server_card::Header {
                name: "X-Api-Key".into(),
                description: None,
                prefix: String::new(),
                required: true,
            }],
            skills: false,
            tasks: false,
        };
        for (name, url, looking, found) in [
            (
                "add-url-looking",
                "https://mcp.example-crm.com/mcp",
                true,
                None,
            ),
            (
                "add-url-found",
                "https://mcp.atlassian.com/v1/mcp",
                false,
                Some(atlassian),
            ),
            (
                "add-url-header",
                "https://mcp.example-crm.com/mcp",
                false,
                Some(crm),
            ),
            (
                "add-url-none",
                "https://tools.internal.acme.dev/mcp",
                false,
                None,
            ),
        ] {
            cx.update_window(handle.into(), |_, window, cx| {
                settings.update(cx, |s, cx| {
                    s.preview_mcp_lookup(url, looking, found, window, cx)
                });
            })
            .unwrap();
            shoot(&mut cx, name);
            if name == "add-url-header" {
                // Another URL takes back the untouched row and what the card
                // asked for.
                cx.update_window(handle.into(), |_, window, cx| {
                    let mcp = settings.read(cx).mcp_settings();
                    assert_eq!(
                        mcp.read(cx).form_headers(cx),
                        (
                            vec!["X-Api-Key".to_string()],
                            vec!["X-Api-Key".to_string()],
                            false
                        )
                    );
                    mcp.update(cx, |m, cx| m.type_url("http://localhost:1/mcp", window, cx));
                    assert_eq!(mcp.read(cx).form_headers(cx), (vec![], vec![], false));
                })
                .unwrap();
            }
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/project-settings-ui-test"]
fn project_settings_ui_preview() {
    use crate::agents::{Icon, IconChange};
    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><rect width="24" height="24" rx="5" fill="#E8590C"/><circle cx="12" cy="12" r="6" fill="white"/></svg>"##;
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/project-settings-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().join("data"));
        let (checkout, moved) = (temp.path().join("checkout"), temp.path().join("moved"));
        std::fs::create_dir_all(checkout.join("src")).unwrap();
        std::fs::create_dir_all(&moved).unwrap();
        let mut project = crate::store::ProjectRecord::new("Girard".into(), checkout.clone());
        project.id = "preview-project".into();
        project.orchestrator_session_id = Some("in-folder".into());
        let mut other = crate::store::ProjectRecord::new("Other".into(), temp.path().join("other"));
        std::fs::create_dir_all(&other.path).unwrap();
        let mut orchestrator =
            crate::store::SessionRecord::new(&other, crate::store::AgentSetup::default());
        orchestrator.project_orchestrator = true;
        other.orchestrator_session_id = Some(orchestrator.id.clone());
        crate::store::save_session(&orchestrator).unwrap();
        crate::store::save_projects(&[project.clone(), other.clone()]).unwrap();
        // A chat in the folder, one in a folder inside it, and one elsewhere,
        // as a ticket's in its worktree.
        let worktree = temp.path().join("data/worktrees/preview-project/t");
        for (id, cwd) in [
            ("in-folder", checkout.clone()),
            ("in-src", checkout.join("src")),
            ("in-worktree", worktree.clone()),
        ] {
            let mut session =
                crate::store::SessionRecord::new(&project, crate::store::AgentSetup::default());
            session.id = id.into();
            session.title = id.into();
            session.project_orchestrator = id == "in-folder";
            session.cwd = cwd;
            crate::store::save_session(&session).unwrap();
        }

        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1100.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        let handle: gpui_kit::AnyWindowHandle = handle.into();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..3 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(250));
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle)
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                // An icon shows in the sidebar and survives a restart.
                let icon = Icon::from_bytes(SVG.as_bytes().to_vec()).unwrap();
                w.set_project_icon(&project.id, IconChange::Set(icon), window, cx);
                assert!(w.project_icon(&project.id).is_some_and(|p| p.is_file()));
                assert!(
                    crate::store::project_dir(&project.id)
                        .join("icon.svg")
                        .is_file()
                );

                // Moving to a folder another project uses, or to no folder.
                assert_eq!(
                    w.relocate_refusal(&project.id, &other.path, cx),
                    Some("Another project uses this folder.")
                );
                assert_eq!(
                    w.relocate_refusal(&project.id, &temp.path().join("missing"), cx),
                    Some("Choose a folder.")
                );
                assert_eq!(w.relocate_refusal(&project.id, &moved, cx), None);
                let (old, _) = w.apply_relocation(&project.id, moved.clone(), cx).unwrap();
                assert_eq!(old, checkout);
                assert_eq!(w.project(&project.id).unwrap().path, moved);
                let cwd = |id: &str| w.session_by_id(id, cx).unwrap().read(cx).record.cwd.clone();
                assert_eq!(cwd("in-folder"), moved);
                assert_eq!(cwd("in-src"), moved.join("src"));
                assert_eq!(cwd("in-worktree"), worktree);
                let saved = crate::store::load_projects();
                assert_eq!(
                    saved.iter().find(|p| p.id == project.id).unwrap().path,
                    moved
                );

                w.open_project_settings(project.id.clone(), window, cx);
            })
        })
        .unwrap();
        shoot(&mut cx, "dialog");
        cx.update_window(handle, |_, window, cx| {
            assert!(window.find("project-icon-remove").bounds().size.width > px(0.));
            assert!(window.find("project-folder-change").bounds().size.width > px(0.));
            window.close_dialog(cx);
            workspace.update(cx, |w, cx| {
                w.set_project_icon(&project.id, IconChange::Remove, window, cx);
                assert_eq!(w.project_icon(&project.id), None);
                w.open_project_settings(project.id.clone(), window, cx);
            })
        })
        .unwrap();
        shoot(&mut cx, "dialog-no-icon");
        cx.update_window(handle, |_, window, cx| {
            window.close_dialog(cx);
            workspace.update(cx, |w, cx| {
                let icon = Icon::from_bytes(SVG.as_bytes().to_vec()).unwrap();
                w.set_project_icon(&project.id, IconChange::Set(icon), window, cx);
            })
        })
        .unwrap();
        shoot(&mut cx, "sidebar");

        // Removing the project removes its icon.
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                // Removing stops each session, which reads its transcript.
                for session in w.project_sessions(&project.id, cx) {
                    session.update(cx, |s, cx| s.ensure_transcript(cx));
                }
                w.remove_project_now(&project.id, false, window, cx)
            })
        })
        .unwrap();
        assert!(!crate::store::project_dir(&project.id).exists());
    }
}

/// A project's Analytics dialog over tickets with stage logs, a chat with
/// a month of turns, and both appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/project-analytics-ui-test"]
fn project_analytics_preview() {
    use crate::kanban::{Stage, StageEntry, Ticket};
    use crate::store::{AgentSetup, ChatItem, ProjectRecord, SessionRecord, TurnTiming};
    use crate::token_usage::{TicketSessionUsage, TimeTotal, UsageRole, UsageTotal};
    use chrono::{Duration as Span, Utc};
    use providers::api_cost::{Tally, TokenCount};

    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/project-analytics-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    // Prices from a cache file, as no download runs here.
    let prices = tempfile::tempdir().unwrap();
    std::fs::write(
        prices.path().join("api-prices.json"),
        r#"{
            "claude-opus-4-5": {"input_cost_per_token": 5e-06, "output_cost_per_token": 2.5e-05, "cache_read_input_token_cost": 5e-07},
            "claude-sonnet-4-5": {"input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05, "cache_read_input_token_cost": 3e-07},
            "gpt-5": {"input_cost_per_token": 1.25e-06, "output_cost_per_token": 1e-05, "cache_read_input_token_cost": 1.25e-07}
        }"#,
    )
    .unwrap();
    providers::api_cost::set_cache_dir(prices.path().to_path_buf());
    let usage = |models: &[(&str, u64, u64, u64)], llm_ms: u64, tool_ms: u64, waiting_ms: u64| {
        let mut tally = Tally::default();
        for (model, input, output, cache_read) in models {
            tally.add(
                model,
                TokenCount {
                    input: *input,
                    output: *output,
                    cache_read: *cache_read,
                    ..Default::default()
                },
            );
        }
        UsageTotal {
            models: tally,
            turns: 12,
            time: TimeTotal {
                llm_ms,
                tool_ms,
                waiting_ms,
                unsplit_ms: 0,
            },
            ..Default::default()
        }
    };
    let footer = |days_ago: i64, model: &str, input: u64, output: u64| ChatItem::Result {
        is_error: false,
        duration_ms: 200_000,
        num_turns: 1,
        input_tokens: input,
        output_tokens: output,
        cached_tokens: input / 2,
        at: Some(Utc::now() - Span::days(days_ago)),
        model: Some(model.into()),
        harness: None,
        timing: Some(TurnTiming {
            llm_ms: 90_000 + days_ago as u64 * 3_000,
            tool_ms: 60_000,
            waiting_ms: 20_000,
        }),
        files: Vec::new(),
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = crate::store::TestDataDir::new(temp.path().join("data"));
        let checkout = temp.path().join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        let mut project = ProjectRecord::new("Girard".into(), checkout);
        project.id = "preview-project".into();
        crate::store::save_projects(std::slice::from_ref(&project)).unwrap();

        let now = Utc::now();
        let log = |entries: &[(Stage, i64)]| {
            entries
                .iter()
                .map(|(stage, hours_ago)| StageEntry {
                    stage: *stage,
                    at: now - Span::hours(*hours_ago),
                })
                .collect::<Vec<_>>()
        };
        let tickets = [
            (
                "Add project analytics",
                usage(
                    &[("claude-opus-4-5", 2_400_000, 180_000, 9_000_000)],
                    5_400_000,
                    3_100_000,
                    900_000,
                ),
                Some(usage(
                    &[("gpt-5", 600_000, 40_000, 1_000_000)],
                    1_200_000,
                    600_000,
                    0,
                )),
                log(&[
                    (Stage::Todo, 80),
                    (Stage::Planning, 60),
                    (Stage::InProgress, 58),
                    (Stage::CodeReview, 30),
                    (Stage::Merge, 26),
                    (Stage::Done, 25),
                ]),
            ),
            (
                "Fix sidebar truncation on narrow windows",
                usage(
                    &[("claude-sonnet-4-5", 900_000, 70_000, 3_000_000)],
                    1_800_000,
                    1_500_000,
                    300_000,
                ),
                None,
                log(&[
                    (Stage::Todo, 50),
                    (Stage::InProgress, 20),
                    (Stage::Done, 12),
                ]),
            ),
            (
                "Markdown preview",
                usage(
                    &[("claude-opus-4-5", 1_100_000, 90_000, 4_000_000)],
                    2_600_000,
                    1_900_000,
                    100_000,
                ),
                None,
                Vec::new(),
            ),
        ];
        for (title, work, review, stages) in tickets {
            let mut ticket =
                Ticket::new(&project, title.into(), String::new(), AgentSetup::default());
            ticket.stage = Stage::Done;
            ticket.stages = stages;
            ticket.usage.insert(
                ticket.session_id.clone(),
                TicketSessionUsage {
                    role: UsageRole::Implementation,
                    usage: work,
                },
            );
            if let Some(review) = review {
                ticket.usage.insert(
                    format!("{}-review", ticket.id),
                    TicketSessionUsage {
                        role: UsageRole::Review,
                        usage: review,
                    },
                );
            }
            ticket.save().unwrap();
        }
        let todo = Ticket::new(
            &project,
            "Write docs".into(),
            String::new(),
            AgentSetup::default(),
        );
        todo.save().unwrap();

        let mut chat = SessionRecord::new(&project, AgentSetup::default());
        chat.title = "Orchestrator".into();
        chat.items = crate::transcript::Transcript::from(
            (0..28)
                .filter(|d| d % 3 != 1)
                .map(|d| {
                    let model = if d % 2 == 0 {
                        "claude-opus-4-5"
                    } else {
                        "gpt-5"
                    };
                    footer(d, model, 200_000 + d as u64 * 20_000, 12_000)
                })
                .collect::<Vec<_>>(),
        );
        chat.usage = Some(usage(
            &[
                ("claude-opus-4-5", 1_500_000, 120_000, 2_000_000),
                ("local-qwen", 300_000, 20_000, 0),
            ],
            2_000_000,
            1_000_000,
            400_000,
        ));
        crate::store::save_session(&chat).unwrap();

        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1100.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        let handle: gpui_kit::AnyWindowHandle = handle.into();
        let shoot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..4 {
                cx.run_until_parked();
                cx.advance_clock(Duration::from_millis(500));
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle)
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        cx.run_until_parked();
        let view = cx
            .update_window(handle, |_, window, cx| {
                let view = workspace.update(cx, |w, cx| {
                    let input = w.project_analytics_input(&project.id, cx).unwrap();
                    assert_eq!(input.tickets.len(), 4);
                    let workspace = cx.entity();
                    cx.new(|cx| {
                        super::analytics_dialog::ProjectAnalyticsView::new(
                            &workspace,
                            project.id.clone(),
                            cx,
                        )
                    })
                });
                let dialog = view.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Project analytics")
                        .w(design::layout_px(super::analytics_dialog::WIDTH))
                        .child(dialog.clone())
                });
                window.render_frame(cx);
                view
            })
            .unwrap();
        shoot(&mut cx, "top");
        for (name, y, metric) in [
            ("cost", 640., None),
            ("time", 640., Some("analytics-metric-time")),
            ("tokens", 640., Some("analytics-metric-tokens")),
            ("bottom", 5000., None),
        ] {
            cx.update_window(handle, |_, window, cx| {
                view.read(cx).preview_scroll(y);
                window.render_frame(cx);
                if let Some(metric) = metric {
                    window.click(metric, cx);
                }
                window.render_frame(cx);
            })
            .unwrap();
            shoot(&mut cx, name);
        }
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/settings-analytics-ui-test"]
fn settings_analytics_preview() {
    use crate::archive::{ArchiveEntry, Day, Kind, Role};
    use crate::kanban::{Stage, StageEntry, Ticket};
    use crate::movable_dialog::MovableDialogExt as _;
    use crate::settings_dialog::{self, SettingsDialog};
    use crate::store::{AgentSetup, ChatItem, ProjectRecord, SessionRecord, TurnTiming};
    use crate::token_usage::{TicketSessionUsage, TimeTotal, UsageRole, UsageTotal};
    use chrono::{Duration as Span, Utc};
    use providers::api_cost::{Tally, TokenCount};

    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/settings-analytics-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let prices = tempfile::tempdir().unwrap();
    std::fs::write(
        prices.path().join("api-prices.json"),
        r#"{
            "claude-opus-5-5": {"input_cost_per_token": 5e-06, "output_cost_per_token": 2.5e-05, "cache_read_input_token_cost": 5e-07},
            "gpt-5.5-codex": {"input_cost_per_token": 1.25e-06, "output_cost_per_token": 1e-05, "cache_read_input_token_cost": 1.25e-07}
        }"#,
    )
    .unwrap();
    providers::api_cost::set_cache_dir(prices.path().to_path_buf());
    let usage = |model: &str, input: u64, output: u64| {
        let mut models = Tally::default();
        models.add(
            model,
            TokenCount {
                input,
                output,
                cache_read: input * 4,
                ..Default::default()
            },
        );
        UsageTotal {
            models,
            turns: 9,
            time: TimeTotal {
                llm_ms: input / 2,
                tool_ms: input / 3,
                ..Default::default()
            },
            ..Default::default()
        }
    };
    let footer = |days_ago: i64, model: &str, input: u64| ChatItem::Result {
        is_error: false,
        duration_ms: 120_000,
        num_turns: 1,
        input_tokens: input,
        output_tokens: input / 20,
        cached_tokens: input / 2,
        at: Some(Utc::now() - Span::days(days_ago)),
        model: Some(model.into()),
        harness: None,
        timing: Some(TurnTiming {
            llm_ms: 60_000,
            tool_ms: 40_000,
            waiting_ms: 0,
        }),
        files: Vec::new(),
    };
    let write = |path: &std::path::Path, bytes: usize| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let _data = crate::store::TestDataDir::new(data.clone());
        let mut projects = Vec::new();
        for name in ["girard", "gpui-web"] {
            let checkout = temp.path().join(name);
            std::fs::create_dir_all(&checkout).unwrap();
            let init = std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&checkout)
                .status()
                .unwrap();
            assert!(init.success());
            projects.push(ProjectRecord::new(name.into(), checkout));
        }
        crate::store::save_projects(&projects).unwrap();

        let now = Utc::now();
        let tickets = [
            (
                0,
                "Copilot Harness",
                "claude-opus-5-5",
                2_400_000,
                Stage::Done,
            ),
            (
                0,
                "Agent Isolation",
                "claude-opus-5-5",
                1_900_000,
                Stage::Done,
            ),
            (
                0,
                "Reset Orchestrator",
                "gpt-5.5-codex",
                3_100_000,
                Stage::Done,
            ),
            (
                1,
                "CEF browser canvas",
                "gpt-5.5-codex",
                2_000_000,
                Stage::Done,
            ),
            (
                0,
                "SQLite analytics",
                "claude-opus-5-5",
                900_000,
                Stage::InProgress,
            ),
        ];
        for (project, title, model, input, stage) in tickets {
            let mut ticket = Ticket::new(
                &projects[project],
                title.into(),
                String::new(),
                AgentSetup::default(),
            );
            ticket.stage = stage;
            ticket.stages = vec![
                StageEntry {
                    stage: Stage::Todo,
                    at: now - Span::days(3),
                },
                StageEntry {
                    stage,
                    at: now - Span::days(1),
                },
            ];
            ticket.usage.insert(
                ticket.session_id.clone(),
                TicketSessionUsage {
                    role: UsageRole::Implementation,
                    usage: usage(model, input, input / 15),
                },
            );
            if stage != Stage::Done {
                write(&ticket.worktree.join("target").join("debug.bin"), 3_000_000);
            }
            ticket.save().unwrap();
        }
        // A worktree no ticket owns any more.
        write(
            &data
                .join("worktrees")
                .join(&projects[0].id)
                .join(uuid::Uuid::new_v4().to_string())
                .join("node_modules")
                .join("big"),
            1_800_000,
        );
        for (ix, project) in projects.iter().enumerate() {
            let mut chat = SessionRecord::new(project, AgentSetup::default());
            chat.title = "Planning chat".into();
            chat.items = crate::transcript::Transcript::from(
                (0..30i64)
                    .filter(|d| (d + ix as i64) % 7 != 5)
                    .map(|d| {
                        let model = if (d + ix as i64) % 3 == 0 {
                            "gpt-5.5-codex"
                        } else {
                            "claude-opus-5-5"
                        };
                        footer(
                            d,
                            model,
                            (300_000 + (d as u64 * 37 % 11) * 60_000) / (ix as u64 + 1),
                        )
                    })
                    .collect::<Vec<_>>(),
            );
            chat.usage = Some(usage(
                "claude-opus-5-5",
                1_200_000 / (ix as u64 + 1),
                60_000,
            ));
            crate::store::save_session(&chat).unwrap();
            // An old chat for the cleanup.
            let mut old = SessionRecord::new(project, AgentSetup::default());
            old.title = "Old question".into();
            old.updated_at = now - Span::days(60);
            old.usage = Some(usage("gpt-5.5-codex", 200_000, 10_000));
            crate::store::save_session(&old).unwrap();
        }
        // A project removed earlier, which only the archive still has.
        let mut gone = std::collections::BTreeMap::new();
        gone.insert(
            Role::Implementation,
            usage("claude-opus-5-5", 700_000, 40_000),
        );
        crate::archive::upsert(&[ArchiveEntry {
            id: uuid::Uuid::new_v4().to_string(),
            kind: Kind::Ticket,
            project_id: Some(uuid::Uuid::new_v4().to_string()),
            project_name: "dotfiles".into(),
            title: "Zsh prompt".into(),
            created_at: now - Span::days(25),
            finished_at: now - Span::days(20),
            usage: gone,
            days: (20..26)
                .map(|d| Day {
                    day: (chrono::Local::now() - Span::days(d)).date_naive(),
                    model: Some("claude-opus-5-5".into()),
                    tokens: TokenCount {
                        input: 120_000,
                        output: 6_000,
                        ..Default::default()
                    },
                    turns: 3,
                    time: TimeTotal::default(),
                })
                .collect(),
            stage: Some(Stage::Done),
            stages: Vec::new(),
        }])
        .unwrap();

        // A month of timed responses, by provider and model.
        let mut samples = Vec::new();
        let models = [
            ("claude", "Claude", "claude-haiku-5-5", 164., 0.6),
            ("copilot", "GitHub Copilot", "gpt-5-mini", 118., 0.9),
            ("claude", "Claude", "claude-sonnet-5-5", 88., 1.2),
            ("bedrock-dev", "Bedrock", "claude-sonnet-5-5", 74., 1.5),
            ("chatgpt", "ChatGPT", "gpt-5.5-codex", 71., 2.6),
            ("claude", "Claude", "claude-opus-5-5", 62., 1.9),
            ("ollama", "Ollama", "qwen3-coder:30b", 41., 0.4),
        ];
        for d in 0..40i64 {
            for (m, (provider, name, model, speed, wait)) in models.iter().enumerate() {
                // Fewer Bedrock and Ollama runs, and none some days.
                let runs = if m == 3 || m == 6 {
                    (d % 3 == 0) as i64
                } else {
                    3 + (d + m as i64) % 3
                };
                for r in 0..runs {
                    let wobble = ((d * 7 + m as i64 * 3 + r * 5) % 11) as f64 / 10. - 0.5;
                    // Sonnet via Claude slowed for a few days.
                    let dip = if m == 2 && (8..12).contains(&d) {
                        0.7
                    } else {
                        1.
                    };
                    let tok_s = speed * dip * (1. + wobble * 0.3);
                    let writing_ms = 4_000 + (r as u64 * 700);
                    let at = now - Span::days(d) - Span::minutes(r * 37);
                    samples.push(crate::speed::SpeedSample {
                        at,
                        day: crate::speed::SpeedSample::local_day(at),
                        provider: provider.to_string(),
                        provider_name: name.to_string(),
                        model: model.to_string(),
                        harness: if *provider == "copilot" {
                            agent_core::HarnessKind::CopilotCli
                        } else if *provider == "chatgpt" {
                            agent_core::HarnessKind::Codex
                        } else {
                            agent_core::HarnessKind::ClaudeCode
                        },
                        output_tokens: (tok_s * writing_ms as f64 / 1000.) as u64,
                        writing_ms,
                        first_token_ms: Some((wait * 1000. * (1. + wobble * 0.4)) as u64),
                        per_turn: *provider == "copilot",
                    });
                }
            }
        }
        crate::speed::record(&samples).unwrap();

        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        for (width, height) in [(1240., 820.), (760., 600.)] {
            let mut workspace = None;
            let handle = cx
                .open_window(size(px(width), px(height)), |window, cx| {
                    let view = cx.new(|cx| Workspace::new(window, cx));
                    workspace = Some(view.clone());
                    cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                })
                .unwrap();
            let workspace = workspace.unwrap();
            let handle: gpui_kit::AnyWindowHandle = handle.into();
            cx.run_until_parked();
            let settings = cx
                .update_window(handle, |_, window, cx| {
                    workspace.update(cx, |w, cx| {
                        let weak = cx.entity().downgrade();
                        let view = cx.new(|cx| {
                            SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx)
                                .with_workspace(weak)
                        });
                        let dialog = view.clone();
                        window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                            d.w(design::layout_px(settings_dialog::WIDTH))
                                .child(dialog.clone())
                        });
                        view
                    })
                })
                .unwrap();
            let shoot = |cx: &mut HeadlessAppContext, name: &str| {
                for _ in 0..4 {
                    cx.run_until_parked();
                    cx.advance_clock(Duration::from_millis(1_500));
                    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                        .unwrap();
                }
                cx.capture_screenshot(handle)
                    .unwrap()
                    .save(output.join(format!("{name}-{appearance}-{width}.png")))
                    .unwrap();
            };
            settings.update(&mut cx, |s, cx| s.preview_section(10, cx));
            shoot(&mut cx, "analytics");
            let (analytics, _) = settings.read_with(&cx, |s, _| s.preview_tabs());
            let names: Vec<(String, bool)> = analytics.clone().unwrap().read_with(&cx, |a, _| {
                a.counted()
                    .unwrap()
                    .projects
                    .iter()
                    .map(|p| (p.key.name.clone(), p.key.removed))
                    .collect()
            });
            assert!(names.contains(&("dotfiles".to_string(), true)), "{names:?}");
            assert!(names.contains(&("girard".to_string(), false)), "{names:?}");

            let analytics = analytics.unwrap();
            analytics.update(&mut cx, |a, cx| a.show_speed(true, cx));
            shoot(&mut cx, "speed");
            let (rows, status) = analytics.read_with(&cx, |a, _| {
                let m = a.measured().unwrap();
                (
                    m.models
                        .iter()
                        .map(|m| (m.provider.clone(), m.model.clone()))
                        .collect::<Vec<_>>(),
                    a.status().unwrap(),
                )
            });
            assert_eq!(rows.len(), 7, "{rows:?}");
            assert_eq!(rows[0].1, "claude-haiku-5-5", "{rows:?}");
            assert!(
                rows.contains(&("bedrock-dev".into(), "claude-sonnet-5-5".into())),
                "{rows:?}"
            );
            assert!(status.contains("tok/s median"), "{status}");
            analytics.update(&mut cx, |a, cx| a.show_speed(false, cx));

            settings.update(&mut cx, |s, cx| s.preview_section(11, cx));
            shoot(&mut cx, "disk");
            let (_, disk) = settings.read_with(&cx, |s, _| s.preview_tabs());
            let (done, orphans) = disk.unwrap().read_with(&cx, |d, _| {
                let r = d.report().unwrap();
                (
                    r.projects
                        .iter()
                        .map(|p| p.done_tickets.len())
                        .sum::<usize>(),
                    r.projects
                        .iter()
                        .map(|p| p.orphan_worktrees.len())
                        .sum::<usize>(),
                )
            });
            assert_eq!((done, orphans), (4, 1));

            // A Done ticket goes in one click: no confirmation, its usage
            // archived first.
            if width > 1000. {
                let id = cx
                    .update_window(handle, |_, window, cx| {
                        window.close_dialog(cx);
                        workspace.update(cx, |w, cx| {
                            let id = w
                                .workflow
                                .tickets
                                .iter()
                                .find(|t| t.title == "Agent Isolation")
                                .unwrap()
                                .id
                                .clone();
                            w.delete_ticket(&id, window, cx);
                            id
                        })
                    })
                    .unwrap();
                cx.run_until_parked();
                cx.update_window(handle, |_, window, cx| {
                    assert!(!window.has_active_dialog(cx));
                    let w = workspace.read(cx);
                    let left = w.workflow.tickets.iter().find(|t| t.id == id);
                    assert!(left.is_none(), "{:?}", left.and_then(|t| t.error.clone()));
                })
                .unwrap();
                assert!(crate::archive::contains(&id).unwrap());
                assert!(!data.join("tickets").join(format!("{id}.json")).exists());
            }
            cx.update_window(handle, |_, window, _| window.remove_window())
                .unwrap();
        }
    }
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
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1240.), px(820.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.title = "Header band".into();
                let session = cx.new(|cx| Session::new(record, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.active_board = None;
                w.settings.sidebar_collapsed = false;
                w.settings.canvas_tabs.clear();
                w.settings.canvas_open = true;
                cx.notify();
            });
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = workspace.unwrap();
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

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/claude-signals-ui-test"]
fn claude_signals_ui_preview() {
    use crate::{
        session::Session,
        store::{self, ChatItem, Decision, NoticeKind},
    };
    use serde_json::json;
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/claude-signals-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let tool = |id: &str, name: &str, input: serde_json::Value, result: &str| ChatItem::Tool {
        id: id.into(),
        name: name.into(),
        input,
        result: Some(result.into()),
        images: Vec::new(),
        is_error: false,
        nested: false,
        edit: None,
    };
    let items = vec![
        ChatItem::User {
            text: "/code-review high, then mock up the settings dialog".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        },
        tool(
            "f1",
            "ReportFindings",
            json!({"findings": [
                {"file": "src/parse.rs", "line": 4, "summary": "The last token is dropped when the input ends without a newline", "failure_scenario": "Parsing `a b` returns only `a`: the loop breaks before pushing the final token.", "category": "correctness", "verdict": "CONFIRMED"},
                {"file": "src/parse.rs", "line": "2-3", "summary": "Tokens are cloned on every iteration", "failure_scenario": "Large inputs allocate twice.", "category": "efficiency"},
                {"file": "src/lexer.rs", "line": 88, "summary": "Unicode identifiers are rejected", "failure_scenario": "`café` fails to lex.", "category": "correctness", "verdict": "PLAUSIBLE"},
                {"file": "src/main.rs", "line": 12, "summary": "Reuse the existing read_config helper", "category": "reuse"}
            ]}),
            "4 findings reported.",
        ),
        tool(
            "a1",
            "Artifact",
            json!({"url": "https://claude.ai/artifact/AjHRmxvm3kLLqDjMGmWAWC", "title": "Settings dialog variants", "file_path": "/tmp/design/project/canvas.json"}),
            "Updated the Artifact at https://claude.ai/artifact/AjHRmxvm3kLLqDjMGmWAWC (Version 4, version id 1793481562-bd33)",
        ),
        ChatItem::Notice {
            kind: NoticeKind::Warning,
            text: "Retrying the API request (attempt 2 of 10, HTTP 529) in 4s".into(),
            action: None,
        },
        ChatItem::Elicitation {
            request: agent_core::ElicitationRequest {
                request_id: "e1".into(),
                server: "jira".into(),
                message: "Which project should the issue go to?".into(),
                url: None,
                schema: crate::elicitation_card::sample_schema(),
                property_order: vec![
                    "project".into(),
                    "priority".into(),
                    "points".into(),
                    "notify".into(),
                    "labels".into(),
                ],
                title: None,
            },
            content: None,
            decision: Decision::Pending,
        },
        ChatItem::Question {
            request_id: "q1".into(),
            input: json!({"questions": [{
                "question": "Which settings layout should I build?",
                "header": "Layout",
                "multiSelect": false,
                "options": [
                    {"label": "A: Grouped sidebar", "description": "Four labelled groups, the section name as a heading.",
                     "preview": "┌──────────┬────────────────────┐\n│ GENERAL  │ General            │\n│ › Theme  │ Theme   [Dark   ▾] │\n│   Fonts  │ Font    [Inter  ▾] │\n│ AGENTS   │                    │\n│   Models │                    │\n└──────────┴────────────────────┘"},
                    {"label": "B: Tabs", "description": "One row of tabs across the top.",
                     "preview": "[ General | Agents | MCP | Git ]\n─────────────────────────────────\n Theme   [Dark   ▾]\n Font    [Inter  ▾]"},
                    {"label": "C: Single page", "description": "Everything on one scrolling page."}
                ]
            }]}),
            answers: vec![None],
            decision: Decision::Pending,
        },
    ];
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        // Each appearance starts from fresh data, as the first one saves tabs.
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        std::fs::create_dir_all(temp.path().join("src")).unwrap();
        std::fs::write(
            temp.path().join("src/parse.rs"),
            "fn parse() {\n    let mut out = Vec::new();\n    for t in tokens {\n        if t.is_end() { break; }\n        out.push(t);\n    }\n}\n",
        )
        .unwrap();
        let project = store::ProjectRecord::new("Signals preview".into(), temp.path().into());
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.title = "Review and mock-ups".into();
        record.items = crate::transcript::Transcript::from(items.clone());
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1400.), px(1300.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                let session = view.update(cx, |w, cx| {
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
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..6 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        shot(&mut cx, "chat");

        // The findings open in the canvas, and a finding opens its file.
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| w.show_findings(&session, None, cx))
        })
        .unwrap();
        shot(&mut cx, "findings");
        let tab = cx.update(|cx| {
            let w = workspace.read(cx);
            let scope = w.canvas_scope(cx);
            w.settings.canvas_tabs[&scope]
                .active_tab()
                .cloned()
                .unwrap()
        });
        assert_eq!(tab.tool, crate::canvas::CanvasTool::Findings);
        assert!(cx.update(|cx| workspace.read(cx).findings_panels.contains_key(&tab.id)));
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.open_file_at("src/parse.rs", Some(4), window, cx)
            })
        })
        .unwrap();
        shot(&mut cx, "finding-file");
        let opened = cx.update(|cx| {
            let w = workspace.read(cx);
            let scope = w.canvas_scope(cx);
            w.settings.canvas_tabs[&scope]
                .active_tab()
                .cloned()
                .unwrap()
        });
        assert_eq!(opened.tool, crate::canvas::CanvasTool::Editor);
        assert_eq!(opened.path, Some(temp.path().join("src/parse.rs")));
    }
}

/// An agent's create_ticket with files answers once they're copied, off the
/// main thread; edit_ticket then detaches one by name.
#[test]
fn agents_attach_files_to_tickets() {
    use super::peer_mcp::PeerReply;
    use crate::{local_server::ToolCall, session::Session, store};
    use futures::FutureExt as _;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = super::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().join("girard"));
    std::fs::create_dir_all(&project.path).unwrap();
    std::fs::write(project.path.join("crash.log"), "panic").unwrap();
    std::fs::write(project.path.join("notes.txt"), "notes").unwrap();
    std::fs::write(temp.path().join("secret.txt"), "key").unwrap();
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    let mut parts = None;
    let handle = cx
        .open_window(size(px(1000.), px(700.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            let caller = view.update(cx, |w, cx| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.cwd = project.path.clone();
                let id = record.id.clone();
                let session = cx.new(|cx| Session::new(record, cx));
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                w.sessions.push(session);
                id
            });
            parts = Some((view.clone(), caller));
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let (workspace, caller) = parts.unwrap();
    cx.run_until_parked();
    let call = |cx: &mut HeadlessAppContext, call: ToolCall| {
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| w.peer_call(&caller, call, false, cx))
        })
        .unwrap()
    };

    let reply = call(
        &mut cx,
        ToolCall::CreateTicket {
            title: "Crash".into(),
            description: "Fix the crash.".into(),
            attachments: vec!["crash.log".into(), "notes.txt".into(), "crash.log".into()],
        },
    );
    let PeerReply::Later(mut answer) = reply else {
        panic!("files are copied before the call is answered");
    };
    cx.run_until_parked();
    let entry = (&mut answer).now_or_never().unwrap().unwrap();
    let attached = entry["attachments"].as_array().unwrap();
    assert_eq!(attached.len(), 2, "{entry}");
    assert_eq!(attached[0]["name"], "crash.log");
    let notes = std::path::PathBuf::from(attached[1]["path"].as_str().unwrap());
    assert!(notes.exists());

    // Nothing to copy: answered at once.
    let id = entry["id"].as_str().unwrap().to_string();
    let reply = call(
        &mut cx,
        ToolCall::EditTicket {
            id: id.clone(),
            title: None,
            description: None,
            add_attachments: Vec::new(),
            remove_attachments: vec!["notes.txt".into()],
        },
    );
    let PeerReply::Now(Ok(entry)) = reply else {
        panic!("a removal answers at once");
    };
    assert_eq!(entry["attachments"].as_array().unwrap().len(), 1);
    assert!(!notes.exists(), "the detached copy goes");

    // Outside the working directory: refused before anything is copied.
    let reply = call(
        &mut cx,
        ToolCall::EditTicket {
            id,
            title: None,
            description: None,
            add_attachments: vec!["../secret.txt".into()],
            remove_attachments: Vec::new(),
        },
    );
    let PeerReply::Now(Err(error)) = reply else {
        panic!("files outside the working directory are refused");
    };
    assert!(error.contains("outside your working directory"), "{error}");
}

/// Home before it is set up, then with a brief and to-dos, in both
/// appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/home-ui-test"]
fn home_ui_preview() {
    use chrono::{Local, TimeZone as _};

    use crate::{automations::Automation, home, store};
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/home-ui-test");
    std::fs::create_dir_all(&output).unwrap();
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
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut parts = None;
        let handle = cx
            .open_window(size(px(1440.), px(900.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                view.update(cx, |w, cx| {
                    w.active = None;
                    w.settings.active_board = None;
                    w.settings.canvas_open = false;
                    w.settings.home = home::HomeSettings::default();
                    w.open_home(cx);
                });
                parts = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = parts.unwrap();
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            for _ in 0..6 {
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.advance_clock(Duration::from_millis(100));
            }
            cx.run_until_parked();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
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

/// The Appearance page picks presets, saves a typed hex color once typing
/// settles (not at each valid step), and resets to the default orange. No renderer, so
/// CI runs it.
#[test]
fn appearance_picks_and_types_an_accent() {
    use crate::{movable_dialog::MovableDialogExt as _, settings_dialog};
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let _offline = super::OfflineWorkspaces::new();
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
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
    let settings = cx
        .update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let view = cx.new(|cx| {
                    settings_dialog::SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx)
                });
                view.update(cx, |s, _| s.preview_appearance());
                let dialog = view.clone();
                window.open_movable_dialog(cx, "Settings", move |d, _, _| {
                    d.w(design::layout_px(settings_dialog::WIDTH))
                        .child(dialog.clone())
                });
                view
            })
        })
        .unwrap();
    let frame = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    let accent = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, _, cx| design::accent(cx).color)
            .unwrap()
    };
    let type_hex = |cx: &mut HeadlessAppContext, hex: &str| {
        cx.update_window(handle.into(), |_, window, cx| {
            settings.update(cx, |s, cx| s.preview_accent_hex(hex, window, cx))
        })
        .unwrap();
        cx.run_until_parked();
    };
    frame(&mut cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("accent-teal", cx)
    })
    .unwrap();
    assert_eq!(accent(&mut cx), 0x12A594);

    frame(&mut cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("accent-custom", cx)
    })
    .unwrap();
    frame(&mut cx);
    // A color typed digit by digit applies once typing settles, and only
    // the last one.
    type_hex(&mut cx, "112233");
    assert_eq!(accent(&mut cx), 0x12A594, "waits for typing to settle");
    cx.advance_clock(Duration::from_millis(200));
    type_hex(&mut cx, "6b4eff");
    cx.advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    assert_eq!(accent(&mut cx), 0x12A594, "the first color never applied");
    cx.advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    assert_eq!(accent(&mut cx), 0x6B4EFF);
    // Half a color waits.
    type_hex(&mut cx, "6b4e");
    cx.advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(accent(&mut cx), 0x6B4EFF);

    frame(&mut cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("accent-reset", cx)
    })
    .unwrap();
    assert_eq!(accent(&mut cx), design::ACCENT);
    assert_eq!(
        <design::Accent as crate::store::SettingFile>::load().color,
        design::ACCENT
    );
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/microsoft-365-ui-test"]
fn microsoft_365_settings_ui_preview() {
    use crate::{
        graph::{self, Area, GraphConfig, hub::Account},
        settings_dialog::SettingsDialog,
        store,
    };
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/microsoft-365-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let app = GraphConfig {
        tenant: "contoso.onmicrosoft.com".into(),
        client_id: "3f2c9a41-7d1e-4b8a-9c55-1e0b6f7a2d90".into(),
        areas: graph::default_areas(),
    };
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            crate::girard_tools::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(1000.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let page = cx
            .update_window(handle.into(), |_, window, cx| {
                let dialog = workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                });
                let page = dialog.update(cx, |s, _| s.preview_microsoft_365());
                let shown = dialog.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Settings")
                        .w(design::layout_px(crate::settings_dialog::WIDTH))
                        .child(shown.clone())
                });
                page
            })
            .unwrap();
        let hub = cx.update(graph::hub);
        let shot = |name: &str, cx: &mut HeadlessAppContext| {
            for _ in 0..3 {
                cx.advance_clock(Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        shot("1-intro", &mut cx);
        cx.update(|cx| {
            page.update(cx, |p, cx| {
                p.preview_step(0);
                cx.notify();
            })
        });
        shot("2-areas", &mut cx);
        cx.update(|cx| {
            page.update(cx, |p, cx| {
                p.preview_step(2);
                cx.notify();
            })
        });
        shot("3-permissions", &mut cx);
        cx.update(|cx| {
            hub.update(cx, |h, cx| {
                h.preview(
                    app.clone(),
                    None,
                    None,
                    Some(graph::auth::explain(
                        "Signing in didn't work: consent_required: AADSTS65001: The user or \
administrator has not consented to use the application.",
                    )),
                );
                cx.notify();
            });
            page.update(cx, |p, cx| {
                p.preview_step(3);
                cx.notify();
            });
        });
        shot("4-admin-consent", &mut cx);
        // An app approved mostly for reading, as shared org apps often are: Mail and
        // Files are limited, Calendar and Tasks get no tools.
        let granted = [
            "User.Read",
            "User.ReadBasic.All",
            "Files.Read",
            "Chat.Read",
            "Mail.Read",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        cx.update(|cx| {
            hub.update(cx, |h, cx| {
                h.preview(
                    app.clone(),
                    Some(Account {
                        name: "Jan Dryk".into(),
                        email: "jan@contoso.com".into(),
                    }),
                    Some(granted),
                    None,
                );
                cx.notify();
            });
            page.update(cx, |p, cx| {
                p.preview_done();
                cx.notify();
            });
        });
        shot("5-connected", &mut cx);
        // The connected page's switch turns an area off.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(
                gpui_kit::SharedString::from(format!("m365-on-{:?}", Area::Files)),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| assert!(!hub.read(cx).config().areas.contains(&Area::Files)));
    }
}

/// Seeds Settings › Remote access with two paired devices, one online, and
/// some activity.
#[cfg(test)]
fn seed_remote_access(hub: &gpui_kit::Entity<crate::remote::RemoteHub>, cx: &mut gpui_kit::App) {
    use crate::remote::{RemotePrefs, audit::ActivityEntry, devices::PairedDevice, host};
    use remote_protocol::rpc::Role;
    let now = host::unix_now();
    let device = |name: &str, seed: u8, role, paired_days: i64, seen: i64, push: bool| {
        let relay = remote_protocol::RelayKey::from_seed([seed; 32]);
        let id = remote_protocol::DeviceId::from_relay_public(&relay.public()).0;
        PairedDevice {
            device_id: id.clone(),
            name: name.into(),
            platform: "ios".into(),
            noise_public: [seed; 32],
            relay_public: relay.public(),
            role,
            paired_at: now - paired_days * 86_400,
            last_seen: Some(now - seen),
            apns_token: push.then(|| "ab".repeat(32)),
            push_key_id: format!("push.{id}"),
            push_enabled: true,
            push_finished: false,
        }
    };
    let phone = device("Jan’s iPhone", 1, Role::Full, 17, 30, true);
    let ipad = device("iPad mini", 2, Role::View, 57, 4 * 86_400, false);
    let entry = |ago: i64, who: &PairedDevice, what: &str, detail: &str| ActivityEntry {
        at: now - ago,
        device_id: who.device_id.clone(),
        device_name: who.name.clone(),
        what: what.into(),
        detail: detail.into(),
        ..Default::default()
    };
    let activity = vec![
        entry(
            60,
            &phone,
            "Allowed Bash",
            "cargo nextest run · Fix the login redirect",
        ),
        entry(300, &phone, "Sent a message", "Fix the login redirect"),
        entry(
            1_260,
            &phone,
            "Moved ticket to Code review",
            "Export a transcript as Markdown",
        ),
        entry(3_600, &phone, "Connected", ""),
        entry(4 * 86_400, &ipad, "Connected", ""),
        entry(17 * 86_400, &phone, "Paired", "Control"),
    ];
    hub.update(cx, |hub, cx| {
        hub.preview(
            RemotePrefs {
                enabled: true,
                paused: false,
                relay_url: "wss://relay.uxsoft.cz".into(),
            },
            host::HostStatus::Connected,
            vec![phone.clone(), ipad],
            vec![phone.device_id.clone()],
            activity,
            None,
        );
        cx.notify();
    });
}

/// Settings › Remote access without a renderer: switching on with no relay
/// asks for one, the tabs switch, and a device's role and Revoke reach the
/// hub and the socket task.
#[test]
fn remote_access_settings_drive_the_hub() {
    use crate::{
        remote::{self, host::Command, settings::Tab},
        settings_dialog::SettingsDialog,
        store,
    };
    use remote_protocol::rpc::Role;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = super::OfflineWorkspaces::new();
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    let mut workspace = None;
    let handle = cx
        .open_window(size(px(1240.), px(1000.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap();
    let workspace = workspace.unwrap();
    cx.run_until_parked();
    let page = cx
        .update_window(handle.into(), |_, window, cx| {
            let dialog = workspace.update(cx, |w, cx| {
                cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
            });
            let page = dialog.update(cx, |s, _| s.preview_remote_access());
            let shown = dialog.clone();
            window.open_dialog(cx, move |d, _, _| {
                d.title("Settings")
                    .w(design::layout_px(crate::settings_dialog::WIDTH))
                    .child(shown.clone())
            });
            page
        })
        .unwrap();
    let hub = cx.update(remote::hub);
    let frame = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
    };
    let click = |cx: &mut HeadlessAppContext, id: &str| {
        frame(cx);
        cx.update_window(handle.into(), |_, window, cx| {
            window.click(gpui_kit::SharedString::from(id.to_string()), cx)
        })
        .unwrap();
        frame(cx);
    };
    let found = |cx: &mut HeadlessAppContext, id: &'static str| {
        frame(cx);
        cx.update_window(handle.into(), |_, window, _| window.try_find(id).is_some())
            .unwrap()
    };

    // Off by default; switching on with no relay asks for one first.
    cx.update(|cx| assert!(!hub.read(cx).prefs().enabled));
    click(&mut cx, "remote-enabled");
    assert!(found(&mut cx, "remote-relay-test"));
    cx.update(|cx| assert!(!hub.read(cx).prefs().enabled));
    cx.update_window(handle.into(), |_, window, cx| window.close_dialog(cx))
        .unwrap();
    assert!(!found(&mut cx, "remote-relay-test"));

    // With devices, a stand-in for the socket task records the commands.
    cx.update(|cx| seed_remote_access(&hub, cx));
    let mut commands = cx.update(|cx| hub.update(cx, |hub, cx| hub.preview_host(cx)));
    let sent = |commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>| {
        let mut devices = None;
        while let Ok(command) = commands.try_recv() {
            if let Command::SetDevices(d) = command {
                devices = Some(d);
            }
        }
        devices
    };

    click(&mut cx, "remote-tab-activity");
    cx.update(|cx| assert_eq!(page.read(cx).tab(), Tab::Activity));
    click(&mut cx, "remote-tab-devices");
    cx.update(|cx| assert_eq!(page.read(cx).tab(), Tab::Devices));

    // The phone's pushes go off and on again; the iPad, without a token,
    // can't turn them on.
    click(&mut cx, "remote-push-0");
    cx.update(|cx| assert!(!hub.read(cx).devices()[0].push_enabled));
    click(&mut cx, "remote-push-0");
    cx.update(|cx| assert!(hub.read(cx).devices()[0].push_enabled));
    click(&mut cx, "remote-push-1");
    cx.update(|cx| assert!(hub.read(cx).devices()[1].push_enabled));

    // The phone becomes watch-only: saved, and the socket told.
    click(&mut cx, "remote-role-view-0");
    cx.update(|cx| assert_eq!(hub.read(cx).devices()[0].role, Role::View));
    let told = sent(&mut commands).expect("the new devices");
    assert_eq!(told.devices[0].role, Role::View);

    // Revoke asks first, then removes it.
    click(&mut cx, "remote-revoke-0");
    cx.update(|cx| assert_eq!(hub.read(cx).devices().len(), 2));
    click(&mut cx, "confirm-ok");
    cx.update(|cx| {
        let hub = hub.read(cx);
        assert_eq!(hub.devices().len(), 1);
        assert_eq!(hub.devices()[0].name, "iPad mini");
        assert_eq!(hub.activity()[0].what, "Revoked");
    });
    let told = sent(&mut commands).expect("the devices without it");
    assert_eq!(told.devices.len(), 1);
    // Saved off the UI thread.
    let path = crate::remote::devices::path();
    let saved = (0..200).find_map(|_| {
        cx.run_until_parked();
        let saved: Option<crate::remote::devices::Devices> = store::read_json(&path);
        match saved {
            Some(saved) if saved.devices.len() == 1 => Some(saved),
            _ => {
                std::thread::sleep(Duration::from_millis(10));
                None
            }
        }
    });
    assert!(saved.is_some(), "devices.json without the revoked device");

    // Pause disconnects and is kept.
    click(&mut cx, "remote-pause");
    cx.update(|cx| {
        assert!(hub.read(cx).prefs().paused);
        assert_eq!(hub.read(cx).status_word(), "Paused");
    });
    let prefs: crate::remote::RemotePrefs =
        store::read_json(&store::data_dir().join("remote/remote.json")).unwrap();
    assert!(prefs.paused);
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/remote-access-ui-test"]
fn remote_access_settings_ui_preview() {
    use crate::{
        remote::{
            self,
            dialogs::{ChangeRelayDialog, PairDialog, TestState},
            host::TestResult,
            keys::HostKeys,
            pairing::PairingView,
            settings::Tab,
        },
        settings_dialog::SettingsDialog,
        store,
    };
    let output =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/remote-access-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let keys = HostKeys::generate();
    let offer = remote_protocol::pairing::PairingOffer::new(
        "wss://relay.uxsoft.cz".into(),
        keys.noise.public,
        keys.relay.public(),
        remote::host::unix_now() - 8,
    )
    .unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            crate::girard_tools::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1240.), px(1000.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        let workspace = workspace.unwrap();
        cx.run_until_parked();
        let hub = cx.update(remote::hub);
        cx.update(|cx| seed_remote_access(&hub, cx));
        let page = cx
            .update_window(handle.into(), |_, window, cx| {
                let dialog = workspace.update(cx, |w, cx| {
                    cx.new(|cx| SettingsDialog::new(w.hub.clone(), w.mcp.clone(), window, cx))
                });
                let page = dialog.update(cx, |s, _| s.preview_remote_access());
                let shown = dialog.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Settings")
                        .w(design::layout_px(crate::settings_dialog::WIDTH))
                        .child(shown.clone())
                });
                page
            })
            .unwrap();
        let shot = |name: &str, cx: &mut HeadlessAppContext| {
            for _ in 0..3 {
                cx.advance_clock(Duration::from_millis(250));
                cx.run_until_parked();
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
            }
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("{name}-{appearance}.png")))
                .unwrap();
        };
        shot("1-page-devices", &mut cx);
        cx.update(|cx| page.update(cx, |p, cx| p.set_tab(Tab::Activity, cx)));
        shot("2-page-activity", &mut cx);
        cx.update(|cx| page.update(cx, |p, cx| p.set_tab(Tab::Devices, cx)));

        // Pair a device: the QR code, then the approval with its code.
        cx.update(|cx| {
            hub.update(cx, |h, cx| {
                h.preview_pairing(Some(PairingView::Waiting {
                    uri: offer.to_uri(),
                    relay: offer.relay.clone(),
                    expires_at: offer.expires_at,
                }));
                cx.notify();
            })
        });
        cx.update_window(handle.into(), |_, window, cx| {
            let view = cx.new(|cx| PairDialog::with_hub(hub.clone(), window, cx));
            window.open_dialog(cx, move |d, _, _| {
                d.w(design::layout_px(440.)).child(view.clone())
            });
        })
        .unwrap();
        shot("3-pair-qr", &mut cx);
        cx.update(|cx| {
            hub.update(cx, |h, cx| {
                h.preview_pairing(Some(PairingView::Approve {
                    device_id: "x".into(),
                    name: "Jan’s iPhone".into(),
                    platform: "ios".into(),
                    code: "482913".into(),
                }));
                cx.notify();
            })
        });
        shot("4-pair-approve", &mut cx);
        cx.update_window(handle.into(), |_, window, cx| window.close_dialog(cx))
            .unwrap();

        // Change relay, tested.
        let relay = cx
            .update_window(handle.into(), |_, window, cx| {
                let view = cx.new(|cx| ChangeRelayDialog::new(hub.clone(), window, cx));
                let shown = view.clone();
                window.open_dialog(cx, move |d, _, _| {
                    d.title("Change relay")
                        .w(design::layout_px(440.))
                        .child(shown.clone())
                });
                view
            })
            .unwrap();
        cx.update(|cx| {
            relay.update(cx, |r, cx| {
                r.preview_state(
                    TestState::Reached(TestResult {
                        relay: "0.1.36".into(),
                        latency: Duration::from_millis(84),
                    }),
                    cx,
                )
            })
        });
        shot("5-change-relay", &mut cx);
        cx.update(|cx| {
            relay.update(cx, |r, cx| {
                r.preview_state(TestState::Failed("Couldn't find the relay.".into()), cx)
            })
        });
        shot("6-change-relay-failed", &mut cx);
    }
}

/// A damaged `remote.json` reads as off, says so, and isn't saved over.
#[test]
fn remote_access_keeps_a_damaged_settings_file() {
    use crate::{remote, store};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let file = store::data_dir().join("remote/remote.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, r#"{"enabled": true, "relay_url": "wss://re"#).unwrap();
    let mut cx = HeadlessAppContext::with_asset_source(
        Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
        Arc::new(Assets),
    );
    cx.update(|cx| {
        gpui_kit::init(cx);
        design::init(cx);
    });
    let hub = cx.update(remote::hub);
    cx.update(|cx| {
        let read = hub.read(cx);
        assert!(!read.prefs().enabled);
        assert!(read.file_error().is_some());
        assert!(remote::status(cx).1, "the nav warns");
    });
    let saved = cx.update(|cx| hub.update(cx, |hub, cx| hub.set_paused(true, cx)));
    assert!(saved.is_err());
    assert!(std::fs::read_to_string(&file).unwrap().contains("wss://re"));
    let mut bad = file.clone().into_os_string();
    bad.push(".bad");
    assert!(std::path::Path::new(&bad).exists());
}
