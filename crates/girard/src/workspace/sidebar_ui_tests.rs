//! Real-window checks of the sidebar: they need Vulkan, so they are ignored by
//! default and write screenshots under `target/sidebar-ui-test`.

use super::Workspace;
use crate::{
    assets::Assets,
    automations::Automation,
    design,
    session::{Session, Status, TicketPhase},
    store::{self, SidebarPanel},
};
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, HeadlessAppContext, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, PlatformInput, Point, point, px, size,
};
use std::{path::PathBuf, sync::Arc, time::Duration};

fn output() -> PathBuf {
    let output = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/sidebar-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    output
}

/// A window on a fresh workspace in `mode`.
fn open(
    mode: ThemeMode,
    width: f32,
    height: f32,
) -> (HeadlessAppContext, AnyWindowHandle, Entity<Workspace>) {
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
    (cx, handle.into(), workspace.unwrap())
}

fn settle(cx: &mut HeadlessAppContext, handle: AnyWindowHandle) {
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .unwrap();
}

fn shoot(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, name: &str) {
    settle(cx, handle);
    cx.capture_screenshot(handle)
        .unwrap()
        .save(output().join(format!("{name}.png")))
        .unwrap();
}

fn mouse_move(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    position: Point<Pixels>,
    pressed: bool,
) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: pressed.then_some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
    })
    .unwrap();
    settle(cx, handle);
}

fn mouse_down(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, position: Point<Pixels>) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
    })
    .unwrap();
    settle(cx, handle);
}

fn mouse_up(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, position: Point<Pixels>) {
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
    })
    .unwrap();
    settle(cx, handle);
}

/// Where band `id` is, `y` px down it, in the live window.
fn band_at(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    id: &'static str,
    y: f32,
) -> Point<Pixels> {
    cx.update_window(handle, |_, window, _| {
        let band = window.find(id).bounds();
        point(band.left(), band.top() + px(y))
    })
    .unwrap()
}

/// Drags the handle at `from` through `steps`, leaving the button down.
fn drag_through(
    cx: &mut HeadlessAppContext,
    handle: AnyWindowHandle,
    from: Point<Pixels>,
    steps: &[f32],
) {
    mouse_move(cx, handle, from, false);
    mouse_down(cx, handle, from);
    for x in steps {
        mouse_move(cx, handle, point(px(*x), from.y), true);
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn sidebar_handle_ui_preview() {
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let project = store::ProjectRecord::new("Handle".into(), temp.path().into());
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        let (mut cx, handle, workspace) = open(mode, 1240., 820.);
        settle(&mut cx, handle);
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            shoot(cx, handle, &format!("handle-{name}-{appearance}"));
        };
        let state = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                (w.settings.sidebar_collapsed, w.settings.sidebar_width)
            })
        };

        // The line is the sidebar's last pixel.
        let edge = band_at(&mut cx, handle, "sidebar-resize", 300.);
        assert_eq!(edge.x, px(design::SIDEBAR_WIDTH - 1.));
        shot(&mut cx, "rest");
        mouse_move(&mut cx, handle, edge, false);
        shot(&mut cx, "hover");
        cx.advance_clock(Duration::from_secs(1));
        shot(&mut cx, "hover-tooltip");

        // Grabbable either side of the line: from over the main pane here.
        drag_through(
            &mut cx,
            handle,
            point(edge.x + px(3.), edge.y),
            &[340., 400.],
        );
        assert_eq!(state(&mut cx), (false, Some(400.)));
        shot(&mut cx, "drag");
        mouse_move(&mut cx, handle, point(px(900.), edge.y), true);
        assert_eq!(state(&mut cx).1, Some(design::SIDEBAR_MAX_WIDTH));
        shot(&mut cx, "max");
        mouse_move(&mut cx, handle, point(px(200.), edge.y), true);
        assert_eq!(state(&mut cx).1, Some(design::SIDEBAR_MIN_WIDTH));
        shot(&mut cx, "min");

        // Past the snap point it holds its minimum until the drag ends.
        mouse_move(&mut cx, handle, point(px(120.), edge.y), true);
        assert_eq!(state(&mut cx), (false, Some(design::SIDEBAR_MIN_WIDTH)));
        shot(&mut cx, "pending");
        mouse_up(&mut cx, handle, point(px(120.), edge.y));
        assert_eq!(
            state(&mut cx),
            (true, None),
            "collapses, keeping the width from before the drag"
        );
        assert!(cx.update(|cx| workspace.read(cx).panel_drag.is_none()));
        shot(&mut cx, "rail");

        // From the rail, and grabbable from inside it: staying below the snap
        // point leaves it on the rail, without a readout.
        let rail = band_at(&mut cx, handle, "sidebar-resize", 300.);
        assert_eq!(rail.x, px(design::SIDEBAR_RAIL - 1.));
        drag_through(
            &mut cx,
            handle,
            point(rail.x - px(3.), rail.y),
            &[80., 100.],
        );
        assert_eq!(state(&mut cx), (true, None));
        assert!(cx.update(|cx| {
            workspace
                .read(cx)
                .panel_drag
                .as_ref()
                .unwrap()
                .readout
                .is_none()
        }));
        mouse_up(&mut cx, handle, point(px(100.), rail.y));
        assert_eq!(state(&mut cx), (true, None));

        drag_through(&mut cx, handle, rail, &[200., 320.]);
        assert_eq!(state(&mut cx), (false, Some(320.)));
        shot(&mut cx, "from-rail");
        mouse_up(&mut cx, handle, point(px(320.), rail.y));
        assert_eq!(state(&mut cx), (false, Some(320.)));

        // A double-click restores the default.
        cx.update_window(handle, |_, window, cx| {
            window.double_click("sidebar-resize", cx);
            window.render_frame(cx);
        })
        .unwrap();
        settle(&mut cx, handle);
        assert_eq!(state(&mut cx), (false, None));

        // The canvas's edge behaves the same.
        cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_canvas(cx)));
        settle(&mut cx, handle);
        let canvas = band_at(&mut cx, handle, "canvas-resize", 300.);
        drag_through(
            &mut cx,
            handle,
            point(canvas.x - px(3.), canvas.y),
            &[800., 700.],
        );
        shot(&mut cx, "canvas-drag");
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.canvas_width),
            Some(540.)
        );
        mouse_move(&mut cx, handle, point(px(1200.), canvas.y), true);
        shot(&mut cx, "canvas-pending");
        assert!(cx.update(|cx| workspace.read(cx).settings.canvas_open));
        mouse_up(&mut cx, handle, point(px(1200.), canvas.y));
        assert!(!cx.update(|cx| workspace.read(cx).settings.canvas_open));
    }
}

/// Sessions in every state across four projects, and automations, in `w`.
/// Returns the projects' ids, and each session by title.
fn seed(
    w: &mut Workspace,
    folder: &std::path::Path,
    cx: &mut gpui_kit::Context<Workspace>,
) -> std::collections::HashMap<&'static str, String> {
    let mut ids = std::collections::HashMap::new();
    let projects: Vec<store::ProjectRecord> = ["girard", "infra", "docs", "website"]
        .into_iter()
        .map(|name| {
            let dir = folder.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let mut project = store::ProjectRecord::new(name.into(), dir);
            project.id = name.into();
            project
        })
        .collect();
    let sessions: &[(&str, &'static str, Status, bool, bool)] = &[
        ("girard", "Orchestrator", Status::Idle, true, false),
        (
            "girard",
            "SQLite analytics",
            Status::NeedsInput,
            false,
            false,
        ),
        (
            "girard",
            "Fix webview crash on resize",
            Status::Error,
            false,
            false,
        ),
        ("girard", "Sidebar redesign", Status::Working, false, false),
        (
            "girard",
            "Processes tool design",
            Status::Idle,
            false,
            false,
        ),
        (
            "girard",
            "Copilot question channel",
            Status::Idle,
            false,
            false,
        ),
        (
            "girard",
            "SQL migration for flags",
            Status::Idle,
            false,
            true,
        ),
        ("girard", "Theme toggle polish", Status::Idle, false, true),
        ("infra", "Orchestrator", Status::Idle, true, false),
        (
            "infra",
            "Rotate staging certs",
            Status::NeedsInput,
            false,
            false,
        ),
        ("infra", "Migrate CI runners", Status::Working, false, false),
        ("infra", "SQL backup retention", Status::Idle, false, true),
        (
            "docs",
            "API reference pass",
            Status::NeedsInput,
            false,
            false,
        ),
        ("website", "Changelog page copy", Status::Idle, false, false),
    ];
    let now = chrono::Utc::now();
    for (ix, (project, title, status, orchestrator, done)) in sessions.iter().copied().enumerate() {
        let project = projects.iter().find(|p| p.id == project).unwrap();
        let mut record = store::SessionRecord::new(project, store::AgentSetup::default());
        record.title = title.into();
        record.updated_at = now - chrono::Duration::minutes(ix as i64 * 7);
        record.project_orchestrator = orchestrator;
        record.flagged = title == "Processes tool design";
        if done {
            record.ticket = Some(TicketPhase::Done);
        }
        if !orchestrator {
            ids.insert(title, record.id.clone());
        }
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, _| s.preview_status(status));
        w.sessions.push(session);
    }
    w.projects = projects;
    ids
}

/// A scheduled automation in `project`, its chat in `status`.
fn automation(
    w: &mut Workspace,
    name: &str,
    project: Option<&str>,
    enabled: bool,
    status: Status,
    cx: &mut gpui_kit::Context<Workspace>,
) {
    let mut record = store::SessionRecord::new(
        &store::ProjectRecord::new("automation".into(), std::env::temp_dir()),
        store::AgentSetup::default(),
    );
    record.project_id = project.map(str::to_string);
    record.title = name.into();
    let now = chrono::Utc::now();
    let mut automation = Automation {
        id: name.to_lowercase().replace(' ', "-"),
        name: name.into(),
        // Scheduled soonest first: this one before the daily rest.
        schedule: if name.starts_with("Nightly") {
            "* * * * *"
        } else {
            "0 9 * * *"
        }
        .into(),
        instructions: "Preview".into(),
        project_id: project.map(str::to_string),
        session_id: record.id.clone(),
        enabled,
        created_at: now,
        last_run_at: None,
        next_run_at: None,
    };
    automation.reschedule(now);
    record.automation_id = Some(automation.id.clone());
    let session = cx.new(|cx| Session::new(record, cx));
    session.update(cx, |s, _| s.preview_status(status));
    w.sessions.push(session);
    w.automations
        .update(cx, |a, cx| a.add(automation, cx))
        .unwrap();
}

fn titles(workspace: &Entity<Workspace>, cx: &mut HeadlessAppContext) -> Vec<String> {
    cx.update(|cx| {
        workspace
            .read(cx)
            .sidebar_sessions(cx)
            .iter()
            .map(|s| s.read(cx).record.title.clone())
            .collect()
    })
}

fn select(
    workspace: &Entity<Workspace>,
    handle: AnyWindowHandle,
    cx: &mut HeadlessAppContext,
    panel: SidebarPanel,
) {
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.select_panel(panel, window, cx));
    })
    .unwrap();
    settle(cx, handle);
}

/// Every panel the sidebar has, and what going between them does.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn sidebar_panels_ui_preview() {
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let (mut cx, handle, workspace) = open(mode, 1240., 900.);
        settle(&mut cx, handle);
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            shoot(cx, handle, &format!("panel-{name}-{appearance}"));
        };

        // Before any project.
        shot(&mut cx, "first-run");
        assert_eq!(
            cx.update(|cx| workspace.read(cx).sidebar_panel(cx)),
            None,
            "nothing to show yet"
        );

        let folder = temp.path().to_path_buf();
        let ids = cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let ids = seed(w, &folder, cx);
                automation(
                    w,
                    "Weekly release notes",
                    Some("girard"),
                    true,
                    Status::NeedsInput,
                    cx,
                );
                automation(
                    w,
                    "Flaky test triage",
                    Some("girard"),
                    true,
                    Status::Working,
                    cx,
                );
                automation(
                    w,
                    "Nightly dependency audit",
                    Some("infra"),
                    true,
                    Status::Idle,
                    cx,
                );
                automation(w, "Morning brief", None, true, Status::Idle, cx);
                automation(
                    w,
                    "Stale branch sweep",
                    Some("infra"),
                    false,
                    Status::Idle,
                    cx,
                );
                cx.notify();
                ids
            })
        });
        settle(&mut cx, handle);

        // With nothing open it starts at the first project by name.
        assert_eq!(
            cx.update(|cx| workspace.read(cx).sidebar_panel(cx)),
            Some(SidebarPanel::Project("docs".into()))
        );

        // A project's sessions by what they need, Orchestrator first, and
        // keyboard navigation walks them in that order.
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(&ids["Sidebar redesign"], cx).unwrap();
                w.activate(session, window, cx);
            });
        })
        .unwrap();
        settle(&mut cx, handle);
        assert_eq!(
            cx.update(|cx| workspace.read(cx).sidebar_panel(cx)),
            Some(SidebarPanel::Project("girard".into())),
            "opening a session shows its project"
        );
        let in_order = titles(&workspace, &mut cx);
        assert_eq!(
            in_order[..3],
            [
                "Orchestrator",
                "SQLite analytics",
                "Fix webview crash on resize"
            ]
        );
        assert_eq!(in_order[3], "Sidebar redesign");
        assert!(
            !in_order.iter().any(|t| t == "SQL migration for flags"),
            "Done folds"
        );
        assert!(
            !in_order.iter().any(|t| t == "Weekly release notes"),
            "automations fold"
        );
        shot(&mut cx, "project");

        // The fold says what waits inside it, and opens.
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.automations_expanded.insert("girard".into());
                w.done_expanded.insert("girard".into());
                cx.notify();
            })
        });
        settle(&mut cx, handle);
        assert!(
            titles(&workspace, &mut cx)
                .iter()
                .any(|t| t == "Weekly release notes")
        );
        assert!(
            titles(&workspace, &mut cx)
                .iter()
                .any(|t| t == "SQL migration for flags")
        );
        shot(&mut cx, "project-unfolded");

        // Automations has no screen of its own: the main pane stays.
        let open_before = cx.update(|cx| workspace.read(cx).active.clone());
        select(&workspace, handle, &mut cx, SidebarPanel::Automations);
        assert_eq!(
            cx.update(|cx| workspace.read(cx).active.clone()),
            open_before
        );
        assert_eq!(
            titles(&workspace, &mut cx),
            [
                "Weekly release notes",
                "Flaky test triage",
                "Nightly dependency audit",
                "Morning brief",
                "Stale branch sweep"
            ]
        );
        shot(&mut cx, "automations");

        // Hover gives the row's trailing slot to its actions, which fit it.
        let (run, settings) = cx
            .update_window(handle, |_, window, _| {
                (
                    window.find("automation-run-morning-brief").bounds(),
                    window.find("automation-settings-morning-brief").bounds(),
                )
            })
            .unwrap();
        assert!(settings.right() - run.left() <= px(2. * design::COMPACT_CONTROL));
        mouse_move(&mut cx, handle, settings.center(), false);
        shot(&mut cx, "automations-hover");
        mouse_move(&mut cx, handle, point(px(800.), px(400.)), false);

        // Pausing moves it from Scheduled to Paused, and resuming back.
        let toggle = |cx: &mut HeadlessAppContext, enabled: bool| {
            cx.update_window(handle, |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    w.set_automation_enabled("morning-brief", enabled, window, cx)
                });
            })
            .unwrap();
            settle(cx, handle);
            cx.update(|cx| {
                let a = workspace.read(cx).automations.read(cx);
                let a = a.get("morning-brief").unwrap();
                (a.enabled, a.next_run_at.is_some())
            })
        };
        assert_eq!(toggle(&mut cx, false), (false, false));
        assert_eq!(
            titles(&workspace, &mut cx).last().map(String::as_str),
            Some("Stale branch sweep"),
            "paused goes last, by name"
        );
        assert_eq!(titles(&workspace, &mut cx)[3], "Morning brief");
        shot(&mut cx, "automations-paused");
        assert_eq!(toggle(&mut cx, true), (true, true));

        // Another project opens its board the first time, and the session it
        // showed last from then on, unless that's gone.
        select(
            &workspace,
            handle,
            &mut cx,
            SidebarPanel::Project("infra".into()),
        );
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("infra".to_string())
        );
        shot(&mut cx, "board");
        select(
            &workspace,
            handle,
            &mut cx,
            SidebarPanel::Project("girard".into()),
        );
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_session.clone()),
            Some(ids["Sidebar redesign"].clone())
        );
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            None
        );
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.settings
                    .project_last_session
                    .insert("girard".into(), "gone".into());
                cx.notify();
            })
        });
        select(
            &workspace,
            handle,
            &mut cx,
            SidebarPanel::Project("girard".into()),
        );
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("girard".to_string())
        );

        // Search: within the project, then everywhere, Done included. Keyboard
        // navigation follows what it finds, and changing panel ends it.
        select(
            &workspace,
            handle,
            &mut cx,
            SidebarPanel::Project("girard".into()),
        );
        let search = |cx: &mut HeadlessAppContext, query: &str| {
            cx.update_window(handle, |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    w.sidebar_search
                        .update(cx, |input, cx| input.set_value(query, window, cx));
                    cx.notify();
                });
            })
            .unwrap();
            settle(cx, handle);
        };
        search(&mut cx, "SQL");
        assert_eq!(
            titles(&workspace, &mut cx),
            ["SQLite analytics", "SQL migration for flags"]
        );
        shot(&mut cx, "search");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.sidebar_search_all = true;
                cx.notify();
            })
        });
        settle(&mut cx, handle);
        assert_eq!(
            titles(&workspace, &mut cx),
            [
                "SQLite analytics",
                "SQL migration for flags",
                "SQL backup retention"
            ]
        );
        shot(&mut cx, "search-all");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.sidebar_search_all = false;
                cx.notify();
            })
        });
        search(&mut cx, "kubernetes");
        assert!(titles(&workspace, &mut cx).is_empty());
        shot(&mut cx, "search-none");
        search(&mut cx, "brief");
        select(&workspace, handle, &mut cx, SidebarPanel::Automations);
        assert_eq!(cx.update(|cx| workspace.read(cx).sidebar_query(cx)), "");
        search(&mut cx, "brief");
        assert_eq!(titles(&workspace, &mut cx), ["Morning brief"]);
        shot(&mut cx, "search-automations");
        search(&mut cx, "");

        // Collapsed: projects switch and it stays collapsed; Automations opens it.
        cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
        settle(&mut cx, handle);
        shot(&mut cx, "rail");
        select(
            &workspace,
            handle,
            &mut cx,
            SidebarPanel::Project("infra".into()),
        );
        assert!(cx.update(|cx| workspace.read(cx).settings.sidebar_collapsed));
        select(&workspace, handle, &mut cx, SidebarPanel::Automations);
        assert!(!cx.update(|cx| workspace.read(cx).settings.sidebar_collapsed));

        // Saved panels of projects that are gone fall back.
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.settings.sidebar_panel = Some(SidebarPanel::Project("gone".into()));
                w.settings.active_board = None;
                w.active = None;
                cx.notify();
            })
        });
        assert_eq!(
            cx.update(|cx| workspace.read(cx).sidebar_panel(cx)),
            Some(SidebarPanel::Project("docs".into()))
        );
    }
}

/// Project and settings files from before the rail still load.
#[::core::prelude::v1::test]
fn old_files_still_load() {
    let settings: store::Settings =
        serde_json::from_str(r#"{"active_session": null, "sidebar_collapsed": true}"#).unwrap();
    assert_eq!(settings.sidebar_panel, None);
    assert!(settings.project_last_session.is_empty());
    let project: store::ProjectRecord = serde_json::from_value(serde_json::json!({
        "id": "p", "name": "p", "path": "/tmp/p",
        "created_at": "2026-01-01T00:00:00Z", "collapsed": true
    }))
    .unwrap();
    assert_eq!(project.id, "p");
}

/// Switching projects from the command palette, by keyboard alone.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn palette_switches_projects() {
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let (mut cx, handle, workspace) = open(mode, 1240., 900.);
        settle(&mut cx, handle);
        cx.update(|cx| {
            cx.bind_keys([gpui_kit::KeyBinding::new(
                crate::COMMAND_PALETTE_KEY,
                crate::OpenCommandPalette,
                None,
            )]);
            crate::register_palette_action(handle, &workspace.downgrade(), cx);
        });
        let folder = temp.path().to_path_buf();
        let ids = cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let ids = seed(w, &folder, cx);
                automation(
                    w,
                    "Weekly release notes",
                    Some("girard"),
                    true,
                    Status::NeedsInput,
                    cx,
                );
                cx.notify();
                ids
            })
        });
        settle(&mut cx, handle);
        let press = |cx: &mut HeadlessAppContext, keys: &str| {
            for key in keys.split(' ') {
                cx.update_window(handle, |_, window, cx| {
                    window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
                })
                .unwrap();
                cx.run_until_parked();
            }
            settle(cx, handle);
        };
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.advance_clock(Duration::from_millis(300));
            shoot(cx, handle, &format!("palette-{name}-{appearance}"));
        };
        let panel =
            |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).sidebar_panel(cx));
        let open_session = |cx: &mut HeadlessAppContext, title: &str| {
            let id = ids[title].clone();
            cx.update_window(handle, |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let session = w.session_by_id(&id, cx).unwrap();
                    w.activate(session, window, cx);
                });
            })
            .unwrap();
            settle(cx, handle);
        };

        // Been in infra, now in girard.
        open_session(&mut cx, "Migrate CI runners");
        open_session(&mut cx, "Sidebar redesign");
        assert_eq!(panel(&mut cx), Some(SidebarPanel::Project("girard".into())));

        // Projects lead, most recent first, with what's shown last.
        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        let listed = cx.update(|cx| {
            let w = workspace.read(cx);
            let entries = w.palette_entries(cx);
            let recent = w.settings.recent_targets.clone();
            let sections = crate::palette::rank(&entries, "", &recent);
            assert_eq!(sections[0].heading, "Projects");
            sections[0]
                .entries
                .iter()
                .map(|ix| {
                    let entry = &entries[*ix];
                    (entry.title.clone(), entry.waiting, entry.current)
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(listed[0], ("infra".to_string(), 1, false));
        assert_eq!(listed.last().unwrap(), &("girard".to_string(), 2, true));
        assert!(
            listed
                .iter()
                .any(|(title, waiting, _)| title == "Automations" && *waiting == 1)
        );
        shot(&mut cx, "open");

        // Cmd+K, Enter: back to the project before, and what it last showed.
        press(&mut cx, "enter");
        assert_eq!(panel(&mut cx), Some(SidebarPanel::Project("infra".into())));
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_session.clone()),
            Some(ids["Migrate CI runners"].clone())
        );
        shot(&mut cx, "switched");

        // Typing a project's name leads to it, ahead of what's in it.
        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        press(&mut cx, "w e b");
        shot(&mut cx, "query");
        press(&mut cx, "enter");
        assert_eq!(
            panel(&mut cx),
            Some(SidebarPanel::Project("website".into()))
        );
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("website".to_string()),
            "a first visit shows the board"
        );

        // Automations is one of the places to go, and leaves the main pane be.
        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        press(&mut cx, "a u t o m a t i o n s");
        press(&mut cx, "enter");
        assert_eq!(panel(&mut cx), Some(SidebarPanel::Automations));
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("website".to_string())
        );
    }
}

/// Choosing a view from the collapsed rail, with real clicks and keys.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn rail_menu_ui_preview() {
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let (mut cx, handle, workspace) = open(mode, 1240., 900.);
        settle(&mut cx, handle);
        let folder = temp.path().to_path_buf();
        let ids = cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let ids = seed(w, &folder, cx);
                automation(
                    w,
                    "Weekly release notes",
                    Some("girard"),
                    true,
                    Status::NeedsInput,
                    cx,
                );
                automation(
                    w,
                    "Flaky test triage",
                    Some("girard"),
                    true,
                    Status::Working,
                    cx,
                );
                automation(w, "Morning brief", None, true, Status::Idle, cx);
                automation(
                    w,
                    "Stale branch sweep",
                    Some("infra"),
                    false,
                    Status::Idle,
                    cx,
                );
                // Enough to scroll.
                let website = w
                    .projects
                    .iter()
                    .find(|p| p.id == "website")
                    .unwrap()
                    .clone();
                for ix in 0..30 {
                    let mut record =
                        store::SessionRecord::new(&website, store::AgentSetup::default());
                    record.title = format!("Page copy {ix}");
                    w.sessions.push(cx.new(|cx| Session::new(record, cx)));
                }
                w.settings.sidebar_collapsed = true;
                cx.notify();
                ids
            })
        });
        settle(&mut cx, handle);
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.advance_clock(Duration::from_millis(300));
            shoot(cx, handle, &format!("rail-menu-{name}-{appearance}"));
        };
        let press = |cx: &mut HeadlessAppContext, keys: &str| {
            for key in keys.split(' ') {
                cx.update_window(handle, |_, window, cx| {
                    window.dispatch_keystroke(gpui_kit::Keystroke::parse(key).unwrap(), cx);
                })
                .unwrap();
                cx.run_until_parked();
            }
            settle(cx, handle);
        };
        let click = |cx: &mut HeadlessAppContext, id: &'static str| {
            cx.update_window(handle, |_, window, cx| window.click(id, cx))
                .unwrap();
            settle(cx, handle);
            cx.advance_clock(Duration::from_millis(300));
            settle(cx, handle);
        };
        let menu = |cx: &mut HeadlessAppContext| {
            cx.update_window(handle, |_, window, _| {
                window.try_find("popup-menu").map(|m| m.bounds())
            })
            .unwrap()
        };
        let state = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                (
                    w.sidebar_panel(cx),
                    w.settings.active_board.clone(),
                    w.active.as_ref().map(|s| s.read(cx).record.title.clone()),
                    w.settings.sidebar_collapsed,
                )
            })
        };
        let in_project = |id: &str| Some(SidebarPanel::Project(id.to_string()));

        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(&ids["Migrate CI runners"], cx).unwrap();
                w.activate(session, window, cx);
                let session = w.session_by_id(&ids["Sidebar redesign"], cx).unwrap();
                w.activate(session, window, cx);
            });
        })
        .unwrap();
        settle(&mut cx, handle);
        let before = state(&mut cx);
        assert_eq!(before.0, in_project("girard"));
        shot(&mut cx, "rest");

        // The tile opens a menu beside it, and nothing switches yet.
        click(&mut cx, "rail-project-girard");
        let bounds = menu(&mut cx).expect("the tile opens its menu");
        let tile = cx
            .update_window(handle, |_, window, _| {
                window.find("rail-project-girard").bounds()
            })
            .unwrap();
        assert!(bounds.left() >= tile.right(), "beside the tile: {bounds:?}");
        assert_eq!(state(&mut cx), before);
        shot(&mut cx, "current");
        // The last row is Done: its submenu opens to the side.
        press(&mut cx, "up right");
        shot(&mut cx, "submenu");
        press(&mut cx, "escape");
        press(&mut cx, "escape");
        settle(&mut cx, handle);
        if menu(&mut cx).is_some() {
            press(&mut cx, "escape");
        }
        assert!(menu(&mut cx).is_none(), "escape closes it");
        assert_eq!(state(&mut cx), before);

        // Another project: still nothing switches until a row is chosen.
        click(&mut cx, "rail-project-infra");
        assert!(menu(&mut cx).is_some());
        assert_eq!(state(&mut cx), before);
        shot(&mut cx, "other");
        // Past the name, Kanban comes first.
        press(&mut cx, "down down enter");
        assert_eq!(
            state(&mut cx),
            (in_project("infra"), Some("infra".to_string()), None, true),
            "Kanban opens, with the rail still collapsed"
        );
        assert!(menu(&mut cx).is_none());

        // Then a session, by keyboard: past the name and Kanban, the Orchestrator.
        click(&mut cx, "rail-project-girard");
        press(&mut cx, "down down down enter");
        let chosen = state(&mut cx);
        assert_eq!(chosen.0, in_project("girard"));
        assert_eq!(chosen.1, None);
        assert_eq!(chosen.2.as_deref(), Some("Orchestrator"));
        assert!(chosen.3);

        // A list longer than the window scrolls instead of overflowing it.
        click(&mut cx, "rail-project-website");
        let bounds = menu(&mut cx).expect("the tile opens its menu");
        assert!(bounds.bottom() <= px(900.), "fits the window: {bounds:?}");
        shot(&mut cx, "long");
        // Going to the last row brings it into view.
        press(&mut cx, "up");
        shot(&mut cx, "long-end");
        press(&mut cx, "escape");
        settle(&mut cx, handle);

        // Automations has its menu too, and leaves the main pane until chosen.
        let before = state(&mut cx);
        click(&mut cx, "rail-automations");
        assert!(menu(&mut cx).is_some());
        assert_eq!(state(&mut cx), before);
        shot(&mut cx, "automations");
        press(&mut cx, "down down enter");
        let chosen = state(&mut cx);
        // It belongs to the project in view, so the panel stays with that.
        assert_eq!(chosen.0, in_project("girard"));
        assert_eq!(chosen.2.as_deref(), Some("Weekly release notes"));
        assert!(chosen.3, "the rail stays collapsed");

        // A right-click still offers the project's own menu, and switches nothing.
        let before = state(&mut cx);
        let tile = cx
            .update_window(handle, |_, window, _| {
                window.find("rail-project-girard").bounds().center()
            })
            .unwrap();
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Right,
                    position: tile,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Right,
                    position: tile,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
        })
        .unwrap();
        settle(&mut cx, handle);
        assert!(
            menu(&mut cx).is_some(),
            "right-click opens the project menu"
        );
        assert_eq!(state(&mut cx), before);
        shot(&mut cx, "right-click");
        press(&mut cx, "escape");
        settle(&mut cx, handle);

        // Expanded, a tile switches at once, without a menu.
        cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
        settle(&mut cx, handle);
        let add = cx
            .update_window(handle, |_, window, _| window.find("add-project").bounds())
            .unwrap();
        // Tiles by name above the add button: docs, girard, infra, website.
        let infra = point(
            add.center().x,
            add.center().y - px(2. * (design::CONTROL + 8.)),
        );
        mouse_move(&mut cx, handle, infra, false);
        mouse_down(&mut cx, handle, infra);
        mouse_up(&mut cx, handle, infra);
        assert_eq!(state(&mut cx).0, in_project("infra"));
        assert!(menu(&mut cx).is_none(), "no menu while expanded");
    }
}

/// What the code review found: panels staying put, and the rail, list and
/// palette agreeing with what sessions are up to.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn sidebar_keeps_its_place_and_its_story() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let (mut cx, handle, workspace) = open(ThemeMode::Light, 1240., 900.);
    settle(&mut cx, handle);
    let folder = temp.path().to_path_buf();
    let ids = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let ids = seed(w, &folder, cx);
            automation(
                w,
                "Weekly release notes",
                Some("girard"),
                true,
                Status::Idle,
                cx,
            );
            automation(
                w,
                "Flaky test triage",
                Some("girard"),
                true,
                Status::Idle,
                cx,
            );
            automation(w, "Morning brief", None, true, Status::Idle, cx);
            cx.notify();
            ids
        })
    });
    settle(&mut cx, handle);
    let open_session = |cx: &mut HeadlessAppContext, id: String| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(&id, cx).unwrap();
                w.activate(session, window, cx);
            });
        })
        .unwrap();
        settle(cx, handle);
    };
    let automation_session = |cx: &mut HeadlessAppContext, id: &str| {
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.automations.read(cx).get(id).unwrap().session_id.clone()
        })
    };
    let panel = |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).sidebar_panel(cx));
    let in_project = |id: &str| Some(SidebarPanel::Project(id.to_string()));
    let search = |cx: &mut HeadlessAppContext, query: &str| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.sidebar_search
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                cx.notify();
            });
        })
        .unwrap();
        settle(cx, handle);
    };
    let set_status = |cx: &mut HeadlessAppContext, id: &str, status: Status| {
        let id = id.to_string();
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(&id, cx).unwrap();
                session.update(cx, |s, _| s.preview_status(status));
                cx.notify();
            })
        });
        settle(cx, handle);
    };

    // A panel that only follows what's open still counts as the one shown: an
    // automation opened from its fold stays there, and the search survives.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let girard = w.session_by_id(&ids["Sidebar redesign"], cx).unwrap();
            w.active = Some(girard);
            w.settings.sidebar_panel = None;
            cx.notify();
        })
    });
    settle(&mut cx, handle);
    assert_eq!(panel(&mut cx), in_project("girard"));
    let triage = automation_session(&mut cx, "flaky-test-triage");
    open_session(&mut cx, triage);
    assert_eq!(panel(&mut cx), in_project("girard"), "stays in the fold");

    // Folded, it still lists the automation that's open, and the keys reach it.
    assert!(cx.update(|cx| !workspace.read(cx).automations_expanded.contains("girard")));
    let listed = titles(&workspace, &mut cx);
    assert!(listed.iter().any(|t| t == "Flaky test triage"));
    assert!(!listed.iter().any(|t| t == "Weekly release notes"));
    shoot(&mut cx, handle, "review-folded-automation");

    // Deleting it reopens what the project showed last, and that stays
    // what the project remembers.
    open_session(&mut cx, ids["Sidebar redesign"].clone());
    let triage = automation_session(&mut cx, "flaky-test-triage");
    open_session(&mut cx, triage);
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.delete_automation_now("flaky-test-triage", window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(panel(&mut cx), in_project("girard"));
    assert_eq!(
        cx.update(|cx| workspace.read(cx).settings.active_session.clone()),
        Some(ids["Sidebar redesign"].clone())
    );

    // On the Automations panel, deleting the open one moves to the next on its
    // list, not to whichever project holds the first session.
    let infra_before = cx.update(|cx| {
        workspace
            .read(cx)
            .settings
            .project_last_session
            .get("infra")
            .cloned()
    });
    let weekly = automation_session(&mut cx, "weekly-release-notes");
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.select_panel(SidebarPanel::Automations, window, cx);
        });
    })
    .unwrap();
    open_session(&mut cx, weekly);
    assert_eq!(panel(&mut cx), Some(SidebarPanel::Automations));
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.delete_automation_now("weekly-release-notes", window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(panel(&mut cx), Some(SidebarPanel::Automations));
    let active = cx.update(|cx| {
        workspace
            .read(cx)
            .active
            .as_ref()
            .map(|s| s.read(cx).record.title.clone())
    });
    assert_eq!(active.as_deref(), Some("Morning brief"));
    // With nothing left there, it goes to a project's own view without
    // rewriting what the other projects remember.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.delete_automation_now("morning-brief", window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(
        panel(&mut cx),
        in_project("girard"),
        "the project last in view"
    );
    assert_eq!(
        cx.update(|cx| {
            workspace
                .read(cx)
                .settings
                .project_last_session
                .get("infra")
                .cloned()
        }),
        infra_before
    );

    // A search of all projects survives opening a hit elsewhere, keeps the
    // keys walking its hits, and forgets its scope once emptied by typing.
    search(&mut cx, "SQL");
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.sidebar_search_all = true;
            cx.notify();
        })
    });
    settle(&mut cx, handle);
    let hits = titles(&workspace, &mut cx);
    assert_eq!(hits.len(), 3);
    open_session(&mut cx, ids["SQL backup retention"].clone());
    assert_eq!(panel(&mut cx), in_project("infra"));
    assert_eq!(cx.update(|cx| workspace.read(cx).sidebar_query(cx)), "sql");
    assert_eq!(titles(&workspace, &mut cx), hits);
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.step_session(-1, window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(titles(&workspace, &mut cx), hits, "stepping keeps the hits");
    search(&mut cx, "");
    assert!(cx.update(|cx| !workspace.read(cx).sidebar_search_all));
    search(&mut cx, "SQL");
    assert!(cx.update(|cx| !workspace.read(cx).sidebar_search_all));
    search(&mut cx, "");

    // A Done ticket with something going on is listed by that, not folded away
    // while the rail reports it, and its spinner keeps turning.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.select_panel(SidebarPanel::Project("girard".into()), window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    set_status(&mut cx, &ids["SQL migration for flags"], Status::NeedsInput);
    let listed = titles(&workspace, &mut cx);
    assert!(
        listed.iter().any(|t| t == "SQL migration for flags"),
        "not folded"
    );
    assert!(
        !listed.iter().any(|t| t == "Theme toggle polish"),
        "idle ones are"
    );
    shoot(&mut cx, handle, "review-done-needs-you");
    // Only this one is working, so the spinner depends on it alone.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            for session in w.sessions.clone() {
                session.update(cx, |s, _| s.preview_status(Status::Idle));
            }
            w.done_expanded.clear();
            cx.notify();
        })
    });
    set_status(&mut cx, &ids["Theme toggle polish"], Status::Working);
    let groups_working = cx.update(|cx| {
        let w = workspace.read(cx);
        w.sidebar_sessions(cx)
            .iter()
            .any(|s| s.read(cx).record.title == "Theme toggle polish")
    });
    assert!(groups_working);
    assert!(
        cx.update(|cx| workspace.read(cx).sidebar_spinning),
        "it turns"
    );

    // The palette's rows keep up with their sessions while it's open.
    cx.update(|cx| {
        cx.bind_keys([gpui_kit::KeyBinding::new(
            crate::COMMAND_PALETTE_KEY,
            crate::OpenCommandPalette,
            None,
        )]);
        crate::register_palette_action(handle, &workspace.downgrade(), cx);
    });
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(
            gpui_kit::Keystroke::parse(crate::COMMAND_PALETTE_KEY).unwrap(),
            cx,
        );
    })
    .unwrap();
    settle(&mut cx, handle);
    let website_waiting = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let view = workspace.read(cx).palette.as_ref()?.upgrade()?;
            view.read(cx).waiting_for("project:website")
        })
    };
    assert_eq!(website_waiting(&mut cx), Some(0));
    set_status(&mut cx, &ids["Changelog page copy"], Status::NeedsInput);
    cx.advance_clock(design::SPINNER_STEP * 2);
    settle(&mut cx, handle);
    assert_eq!(
        website_waiting(&mut cx),
        Some(1),
        "the open palette noticed"
    );
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(gpui_kit::Keystroke::parse("escape").unwrap(), cx);
    })
    .unwrap();
    settle(&mut cx, handle);
    cx.update_window(handle, |_, window, cx| {
        use gpui_kit::component::WindowExt as _;
        window.close_dialog(cx);
    })
    .unwrap();
    settle(&mut cx, handle);

    // A collapsed tile's menu redraws itself only while it's open.
    let tickers = crate::workspace::sidebar::rail_menu_tickers::running();
    cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
    settle(&mut cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("rail-project-girard", cx)
    })
    .unwrap();
    settle(&mut cx, handle);
    cx.advance_clock(design::SPINNER_STEP * 2);
    settle(&mut cx, handle);
    assert!(crate::workspace::sidebar::rail_menu_tickers::running() > tickers);
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(gpui_kit::Keystroke::parse("escape").unwrap(), cx);
    })
    .unwrap();
    settle(&mut cx, handle);
    cx.advance_clock(design::SPINNER_STEP * 3);
    settle(&mut cx, handle);
    assert_eq!(
        crate::workspace::sidebar::rail_menu_tickers::running(),
        tickers,
        "it stops"
    );

    // Rename from a collapsed tile opens the sidebar to show its input.
    assert!(cx.update(|cx| workspace.read(cx).settings.sidebar_collapsed));
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.rename_project("infra".into(), window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    assert!(cx.update(|cx| !workspace.read(cx).settings.sidebar_collapsed));
    assert_eq!(panel(&mut cx), in_project("infra"));
    assert!(cx.update(|cx| workspace.read(cx).renaming_project.is_some()));
    shoot(&mut cx, handle, "review-rename-from-rail");
}

/// A ticket's code review sits under the ticket's row, in the panel, the keys,
/// search and the collapsed tile's menu, and counts on the rail.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn code_reviews_sit_under_their_ticket() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let (mut cx, handle, workspace) = open(ThemeMode::Light, 1240., 900.);
    settle(&mut cx, handle);
    let folder = temp.path().to_path_buf();
    let reviewers = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let ids = seed(w, &folder, cx);
            let girard = w
                .projects
                .iter()
                .find(|p| p.id == "girard")
                .unwrap()
                .clone();
            let mut reviewers = std::collections::HashMap::new();
            for (title, status) in [
                ("Processes tool design", Status::Idle),
                ("Sidebar redesign", Status::Working),
                ("SQL migration for flags", Status::Idle),
            ] {
                let mut ticket = crate::kanban::Ticket::new(
                    &girard,
                    title.into(),
                    "".into(),
                    store::AgentSetup::default(),
                );
                ticket.session_id = ids[title].clone();
                let mut record = store::SessionRecord::new(&girard, store::AgentSetup::default());
                record.title = format!("Review: {title}");
                record.review_of = Some(ticket.id.clone());
                ticket.review = Some(crate::kanban::Review::running(record.id.clone()));
                reviewers.insert(title, record.id.clone());
                let session = cx.new(|cx| Session::new(record, cx));
                session.update(cx, |s, _| s.preview_status(status));
                w.sessions.push(session);
                w.workflow.tickets.push(ticket);
            }
            w.settings.sidebar_panel = Some(SidebarPanel::Project("girard".into()));
            let ticket = w.session_by_id(&ids["Sidebar redesign"], cx).unwrap();
            w.active = Some(ticket);
            cx.notify();
            reviewers
        })
    });
    settle(&mut cx, handle);
    let after = |titles: &[String], title: &str| {
        let ix = titles.iter().position(|t| t == title).unwrap();
        titles.get(ix + 1).cloned()
    };
    let titles_now = titles(&workspace, &mut cx);
    for title in ["Processes tool design", "Sidebar redesign"] {
        assert_eq!(
            after(&titles_now, title),
            Some(format!("Review: {title}")),
            "{titles_now:?}"
        );
    }
    // The Done ticket folds away with its review.
    assert!(
        !titles_now.iter().any(|t| t.contains("SQL migration")),
        "{titles_now:?}"
    );
    shoot(&mut cx, handle, "code-review-nested");

    // A review waiting for you takes its ticket to Needs you, and the rail
    // counts it.
    let waiting = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| workspace.read(cx).project_summary("girard", cx).waiting)
    };
    let before = waiting(&mut cx);
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let reviewer = w
                .session_by_id(&reviewers["Processes tool design"], cx)
                .unwrap();
            reviewer.update(cx, |s, _| s.preview_status(Status::NeedsInput));
            cx.notify();
        })
    });
    settle(&mut cx, handle);
    assert_eq!(waiting(&mut cx), before + 1);
    let titles_now = titles(&workspace, &mut cx);
    let at = |title: &str| titles_now.iter().position(|t| t == title).unwrap();
    assert!(
        at("Processes tool design") < at("Sidebar redesign"),
        "{titles_now:?}"
    );

    // A ticket and its review count once on the rail, as in the panel.
    let summary = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| workspace.read(cx).project_summary("girard", cx))
    };
    let set = |cx: &mut HeadlessAppContext, id: &str, status: Status| {
        let id = id.to_string();
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(&id, cx).unwrap();
                session.update(cx, |s, _| s.preview_status(status));
                cx.notify();
            })
        });
        settle(cx, handle);
    };
    let ticket_id = cx.update(|cx| {
        let w = workspace.read(cx);
        w.workflow
            .tickets
            .iter()
            .find(|t| t.title == "Processes tool design")
            .unwrap()
            .session_id
            .clone()
    });
    let before = summary(&mut cx);
    set(&mut cx, &ticket_id, Status::NeedsInput);
    set(&mut cx, &reviewers["Processes tool design"], Status::Error);
    let both = summary(&mut cx);
    assert_eq!(both.waiting + both.failed, before.waiting + before.failed);
    set(&mut cx, &ticket_id, Status::Idle);
    set(
        &mut cx,
        &reviewers["Processes tool design"],
        Status::NeedsInput,
    );

    // A review whose ticket is gone folds with Done and can be deleted.
    let orphan = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let girard = w
                .projects
                .iter()
                .find(|p| p.id == "girard")
                .unwrap()
                .clone();
            let mut record = store::SessionRecord::new(&girard, store::AgentSetup::default());
            record.title = "Review: Removed ticket".into();
            record.review_of = Some("gone".into());
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session.clone());
            cx.notify();
            session
        })
    });
    settle(&mut cx, handle);
    assert!(
        !titles(&workspace, &mut cx).contains(&"Review: Removed ticket".to_string()),
        "folded into Done"
    );
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert!(w.review_ticket(&orphan.read(cx).record).is_none());
    });
    let in_done = |cx: &mut HeadlessAppContext, open: bool| {
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                if open {
                    w.done_expanded.insert("girard".into());
                } else {
                    w.done_expanded.remove("girard");
                }
                cx.notify();
            })
        });
        settle(cx, handle);
        titles(&workspace, cx).contains(&"Review: Removed ticket".to_string())
    };
    assert!(in_done(&mut cx, true), "listed with Done");
    assert!(!in_done(&mut cx, false));

    // The keys step from a ticket to its review, and the project still
    // reopens the ticket.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let ticket = w.active.clone().unwrap();
            w.activate(ticket, window, cx);
            w.step_session(1, window, cx);
        })
    })
    .unwrap();
    settle(&mut cx, handle);
    cx.update(|cx| {
        let w = workspace.read(cx);
        let active = w.active.as_ref().unwrap().read(cx);
        assert_eq!(active.record.title, "Review: Sidebar redesign");
        assert_eq!(
            w.sidebar_panel(cx),
            Some(SidebarPanel::Project("girard".into()))
        );
        let last = w.settings.project_last_session.get("girard").unwrap();
        let last = w.session_by_id(last, cx).unwrap();
        assert_eq!(last.read(cx).record.title, "Sidebar redesign");
    });

    // Unfolded, Done lists its ticket with the review under it.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.done_expanded.insert("girard".into());
            cx.notify();
        })
    });
    settle(&mut cx, handle);
    let titles_now = titles(&workspace, &mut cx);
    assert_eq!(
        after(&titles_now, "SQL migration for flags"),
        Some("Review: SQL migration for flags".into()),
        "{titles_now:?}"
    );

    // A search brings a ticket's review along, and finds a review alone.
    let search = |cx: &mut HeadlessAppContext, query: &str| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.sidebar_search
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                cx.notify();
            });
        })
        .unwrap();
        settle(cx, handle);
    };
    search(&mut cx, "processes");
    assert_eq!(
        titles(&workspace, &mut cx),
        ["Processes tool design", "Review: Processes tool design"]
    );
    shoot(&mut cx, handle, "code-review-search");
    search(&mut cx, "review: sidebar");
    assert_eq!(titles(&workspace, &mut cx), ["Review: Sidebar redesign"]);
    search(&mut cx, "");

    // Collapsed, the tile's menu nests the reviews too.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.settings.sidebar_collapsed = true;
            cx.notify();
        })
    });
    settle(&mut cx, handle);
    cx.update_window(handle, |_, window, cx| {
        window.click("rail-project-girard", cx)
    })
    .unwrap();
    settle(&mut cx, handle);
    cx.advance_clock(Duration::from_millis(300));
    assert!(
        cx.update_window(handle, |_, window, _| window
            .try_find("popup-menu")
            .is_some())
            .unwrap(),
        "the tile opens its menu"
    );
    shoot(&mut cx, handle, "code-review-menu");
}

/// Collapsing slides the sidebar to the rail over the normal duration, and
/// expanding slides it back, its edge riding along.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn sidebar_slides_ui_preview() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Slide".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let (mut cx, handle, workspace) = open(ThemeMode::Light, 1240., 820.);
    cx.update(|cx| cx.set_reduce_motion(false));
    settle(&mut cx, handle);
    // As the next animation frame would.
    let frame = |cx: &mut HeadlessAppContext, by: u64| {
        cx.advance_clock(Duration::from_millis(by));
        cx.update(|cx| workspace.update(cx, |_, cx| cx.notify()));
        settle(cx, handle);
    };
    let edge = |cx: &mut HeadlessAppContext| band_at(cx, handle, "sidebar-resize", 300.).x;
    let full = edge(&mut cx);
    assert_eq!(full, px(design::SIDEBAR_WIDTH - 1.));
    let rail = px(design::SIDEBAR_RAIL - 1.);

    // The row holds while the panel slides, so the main pane lays out once.
    let slot = |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).sidebar_slot);
    cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
    frame(&mut cx, 0);
    frame(&mut cx, 60);
    let mid = edge(&mut cx);
    assert!(rail < mid && mid < full, "mid-slide at {mid:?}");
    assert_eq!(slot(&mut cx), design::SIDEBAR_WIDTH);
    shoot(&mut cx, handle, "slide-collapsing");
    frame(&mut cx, 400);
    assert_eq!(edge(&mut cx), rail);
    assert_eq!(slot(&mut cx), design::SIDEBAR_RAIL);

    cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
    frame(&mut cx, 0);
    frame(&mut cx, 60);
    let mid = edge(&mut cx);
    assert!(rail < mid && mid < full, "mid-slide at {mid:?}");
    assert_eq!(slot(&mut cx), design::SIDEBAR_WIDTH);
    shoot(&mut cx, handle, "slide-expanding");
    frame(&mut cx, 400);
    assert_eq!(edge(&mut cx), full);
}
