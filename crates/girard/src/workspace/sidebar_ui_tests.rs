//! Real-window checks of the sidebar. Most need Vulkan, so they are ignored by
//! default and write screenshots under `target/sidebar-ui-test`; those without
//! a renderer run everywhere.

use super::Workspace;
use super::sidebar::RowPlace::{self, Below, Top};
use crate::{
    assets::Assets,
    automations::Automation,
    design,
    session::{PermissionChoice, Session, Status, TicketPhase},
    store,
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

/// Goes to `project` as the palette does.
fn go_to(
    workspace: &Entity<Workspace>,
    handle: AnyWindowHandle,
    cx: &mut HeadlessAppContext,
    project: &str,
) {
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.go_to_project(project, window, cx));
    })
    .unwrap();
    settle(cx, handle);
}

/// Clicks `id` in the live window.
fn click(cx: &mut HeadlessAppContext, handle: AnyWindowHandle, id: &'static str) {
    cx.update_window(handle, |_, window, cx| window.click(id, cx))
        .unwrap();
    settle(cx, handle);
}

/// The projects the tree has unfolded, by id.
fn unfolded(workspace: &Entity<Workspace>, cx: &mut HeadlessAppContext) -> Vec<String> {
    cx.update(|cx| workspace.read(cx).settings.sidebar_unfolded.clone())
}

/// The tree: what waits for you across projects on top, every project below,
/// and what clicking around it does.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn sidebar_tree_ui_preview() {
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let (mut cx, handle, workspace) = open(mode, 1240., 900.);
        settle(&mut cx, handle);
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            shoot(cx, handle, &format!("tree-{name}-{appearance}"));
        };

        // Before any project.
        shot(&mut cx, "first-run");
        assert!(unfolded(&workspace, &mut cx).is_empty());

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

        // Everything folded, it lists only what waits for you, from every
        // project and the automations, newest first.
        assert_eq!(
            titles(&workspace, &mut cx),
            [
                "Weekly release notes",
                "SQLite analytics",
                "Fix webview crash on resize",
                "Rotate staging certs",
                "API reference pass"
            ]
        );
        shot(&mut cx, "folded");

        // Opening a session unfolds its project, whose rows leave out what's
        // listed on top already; keyboard navigation walks them in order.
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(&ids["Sidebar redesign"], cx).unwrap();
                w.activate(session, window, cx);
            });
        })
        .unwrap();
        settle(&mut cx, handle);
        assert_eq!(unfolded(&workspace, &mut cx), ["girard"]);
        let in_order = titles(&workspace, &mut cx);
        assert_eq!(
            in_order[5..],
            [
                "Orchestrator",
                "Sidebar redesign",
                "Processes tool design",
                "Copilot question channel"
            ]
        );
        assert_eq!(
            in_order.iter().filter(|t| *t == "SQLite analytics").count(),
            1,
            "listed once"
        );
        shot(&mut cx, "project");

        // The automations' unfold; what waits for you stays on top alone, and
        // idle Done tickets aren't listed at all.
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.settings.automations_unfolded = true;
                cx.notify();
            })
        });
        settle(&mut cx, handle);
        let in_order = titles(&workspace, &mut cx);
        assert!(!in_order.iter().any(|t| t == "SQL migration for flags"));
        assert!(!in_order.iter().any(|t| t == "Theme toggle polish"));
        assert_eq!(
            in_order[in_order.len() - 4..],
            [
                "Flaky test triage",
                "Nightly dependency audit",
                "Morning brief",
                "Stale branch sweep"
            ]
        );
        assert_eq!(
            in_order
                .iter()
                .filter(|t| *t == "Weekly release notes")
                .count(),
            1
        );
        shot(&mut cx, "unfolded");

        // Hover gives an automation's trailing slot to its actions, which fit it.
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

        // Pausing moves it to Paused, last by name, and resuming back.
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
        assert_eq!(toggle(&mut cx, true), (true, true));

        // A project's row opens its board in one click and unfolds it; its
        // chevron folds without leaving what's open.
        click(&mut cx, handle, "project-infra");
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("infra".to_string())
        );
        assert_eq!(unfolded(&workspace, &mut cx), ["girard", "infra"]);
        shot(&mut cx, "board");
        click(&mut cx, handle, "project-fold-girard");
        assert_eq!(unfolded(&workspace, &mut cx), ["infra"]);
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("infra".to_string()),
            "the fold opens nothing"
        );
        click(&mut cx, handle, "project-fold-docs");
        assert_eq!(unfolded(&workspace, &mut cx), ["infra", "docs"]);
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("infra".to_string())
        );
        // The unfolded projects are saved.
        assert_eq!(store::load_settings().sidebar_unfolded, ["infra", "docs"]);

        // The palette's way reopens what a project showed last, or its board
        // when that's gone.
        go_to(&workspace, handle, &mut cx, "girard");
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_session.clone()),
            Some(ids["Sidebar redesign"].clone())
        );
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            None
        );
        assert!(unfolded(&workspace, &mut cx).contains(&"girard".to_string()));
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.settings
                    .project_last_session
                    .insert("girard".into(), "gone".into());
                cx.notify();
            })
        });
        go_to(&workspace, handle, &mut cx, "girard");
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("girard".to_string())
        );

        // Search covers every project and the automations, but not idle Done
        // tickets; keyboard navigation follows what it finds.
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
        assert_eq!(titles(&workspace, &mut cx), ["SQLite analytics"]);
        shot(&mut cx, "search");
        search(&mut cx, "kubernetes");
        assert!(titles(&workspace, &mut cx).is_empty());
        shot(&mut cx, "search-none");
        search(&mut cx, "brief");
        assert_eq!(titles(&workspace, &mut cx), ["Morning brief"]);
        shot(&mut cx, "search-automations");
        search(&mut cx, "");

        // Collapsed: projects switch and it stays collapsed; Automations opens
        // it to list them, leaving the main pane be.
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.settings.automations_unfolded = false;
                w.toggle_sidebar(cx);
            })
        });
        settle(&mut cx, handle);
        shot(&mut cx, "rail");
        go_to(&workspace, handle, &mut cx, "infra");
        assert!(cx.update(|cx| workspace.read(cx).settings.sidebar_collapsed));
        let open_before = cx.update(|cx| workspace.read(cx).settings.active_board.clone());
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| w.show_automations(window, cx));
        })
        .unwrap();
        settle(&mut cx, handle);
        cx.update(|cx| {
            let w = workspace.read(cx);
            assert!(!w.settings.sidebar_collapsed);
            assert!(w.settings.automations_unfolded);
            assert_eq!(w.settings.active_board, open_before);
        });

        // A long project name gives way to the title of what waits for you.
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                let docs = w.projects.iter_mut().find(|p| p.id == "docs").unwrap();
                docs.name = "customer-portal-backend-services".into();
                cx.notify();
            })
        });
        shot(&mut cx, "long-name");
    }
}

/// The app icon's number follows what needs you across projects, automations
/// and the skills sync chat, and the setting that turns it off.
#[::core::prelude::v1::test]
fn the_app_icon_counts_what_needs_you() {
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
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1240.), px(900.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap()
        .into();
    let workspace = workspace.unwrap();
    let badge = |cx: &mut HeadlessAppContext| {
        settle(cx, handle);
        cx.update(|cx| crate::app_badge::shown(cx))
    };
    assert_eq!(badge(&mut cx), 0);

    let folder = temp.path().to_path_buf();
    let ids = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let ids = seed(w, &folder, cx);
            cx.notify();
            ids
        })
    });
    // Three wait and one failed; working and idle ones don't count.
    assert_eq!(badge(&mut cx), 4);

    // Automations, in a project or not, and the skills sync chat.
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            automation(w, "Morning brief", None, true, Status::NeedsInput, cx);
            let infra = Some("infra");
            automation(w, "Nightly audit", infra, true, Status::Error, cx);
            automation(w, "Stale branches", infra, true, Status::Working, cx);
            let mut record =
                store::SessionRecord::new(&w.projects[0], store::AgentSetup::default());
            record.project_id = None;
            record.skills_sync = true;
            let session = cx.new(|cx| Session::new(record, cx));
            session.update(cx, |s, _| s.preview_status(Status::NeedsInput));
            w.sessions.push(session);
            cx.notify();
        })
    });
    assert_eq!(badge(&mut cx), 7);

    // A sidebar search hides rows, not the number.
    let search = |cx: &mut HeadlessAppContext, query: &str| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.sidebar_search
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                cx.notify();
            });
        })
        .unwrap();
    };
    search(&mut cx, "certs");
    assert_eq!(badge(&mut cx), 7);
    search(&mut cx, "");

    // Sessions tell the workspace when they ask and when you answer.
    let session = |cx: &mut HeadlessAppContext, title: &str| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let session = w.session_by_id(&ids[title], cx).unwrap();
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                session
            })
        })
        .unwrap()
    };
    let waiting = session(&mut cx, "SQLite analytics");
    cx.update(|cx| {
        waiting.update(cx, |s, cx| {
            let ix = s.record.items.len() - 1;
            s.respond_permission(ix, PermissionChoice::Deny, cx);
        })
    });
    assert_eq!(badge(&mut cx), 6, "answered");
    let idle = session(&mut cx, "Changelog page copy");
    cx.update(|cx| {
        idle.update(cx, |s, cx| {
            s.preview_status(Status::NeedsInput);
            cx.notify();
        })
    });
    assert_eq!(badge(&mut cx), 7, "asks");

    // A code review counts with its ticket, also one the sidebar hides while
    // it is idle, and on its own when only it needs you.
    let (ticket, reviewer) = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let project = w.projects[0].clone();
            let ticket = w.session_by_id(&ids["Theme toggle polish"], cx).unwrap();
            let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
            let mut reviewed = crate::kanban::Ticket::new(
                &project,
                "Theme toggle polish".into(),
                "Prompt".into(),
                Default::default(),
            );
            reviewed.session_id = ticket.read(cx).id().to_string();
            reviewed.review = Some(crate::kanban::Review::running(record.id.clone()));
            record.review_of = Some(reviewed.id.clone());
            w.workflow.tickets.push(reviewed);
            let reviewer = cx.new(|cx| Session::new(record, cx));
            reviewer.update(cx, |s, _| s.preview_status(Status::NeedsInput));
            w.sessions.push(reviewer.clone());
            cx.notify();
            (ticket, reviewer)
        })
    });
    assert_eq!(badge(&mut cx), 8, "the review alone");
    let report = |cx: &mut HeadlessAppContext, session: &Entity<Session>, status: Status| {
        cx.update(|cx| {
            session.update(cx, |s, _| s.preview_status(status));
            workspace.update(cx, |_, cx| cx.notify());
        })
    };
    report(&mut cx, &ticket, Status::Error);
    assert_eq!(badge(&mut cx), 8, "both, once");
    cx.update(|cx| workspace.update(cx, |w, _| w.sessions.retain(|s| s != &reviewer)));
    report(&mut cx, &ticket, Status::Idle);
    assert_eq!(badge(&mut cx), 7, "removed and retried");

    // A session notifies you whether or not the sidebar has a place for it.
    let stray = session(&mut cx, "Migrate CI runners");
    cx.update(|cx| {
        stray.update(cx, |s, cx| {
            s.record.project_id = None;
            s.preview_status(Status::NeedsInput);
            cx.notify();
        })
    });
    assert_eq!(badge(&mut cx), 8, "outside every project");

    // The switch acts at once, whatever the notifications are set to.
    let prefer = |cx: &mut HeadlessAppContext, badge: bool| {
        cx.update(|cx| {
            cx.set_global(crate::notifications::NotificationPrefs {
                enabled: false,
                badge,
                ..Default::default()
            })
        })
    };
    prefer(&mut cx, false);
    assert_eq!(badge(&mut cx), 0);
    cx.update(|cx| workspace.update(cx, |_, cx| cx.notify()));
    assert_eq!(badge(&mut cx), 0, "stays off");
    prefer(&mut cx, true);
    assert_eq!(badge(&mut cx), 8);
}

/// The tree without a renderer, so it runs everywhere: what waits for you
/// across projects on top, a project's row opening its board in one click,
/// its chevron only folding, and the folds saved.
#[::core::prelude::v1::test]
fn the_tree_puts_what_needs_you_first() {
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
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1240.), px(900.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap()
        .into();
    let workspace = workspace.unwrap();
    let folder = temp.path().to_path_buf();
    let ids = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let ids = seed(w, &folder, cx);
            automation(w, "Morning brief", None, true, Status::NeedsInput, cx);
            cx.notify();
            ids
        })
    });
    settle(&mut cx, handle);

    // Folded, only what waits for you, newest first across projects.
    assert_eq!(
        titles(&workspace, &mut cx),
        [
            "Morning brief",
            "SQLite analytics",
            "Fix webview crash on resize",
            "Rotate staging certs",
            "API reference pass"
        ]
    );

    // A row opens the project's board and unfolds it. The project lists what
    // waits for you again, but the keys step through it once, on top.
    click(&mut cx, handle, "project-infra");
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert_eq!(w.settings.active_board.as_deref(), Some("infra"));
        assert_eq!(w.settings.sidebar_unfolded, ["infra"]);
    });
    assert_eq!(
        rows(&workspace, &mut cx)[3..],
        [
            ("Rotate staging certs".to_string(), Top),
            ("API reference pass".to_string(), Top),
            ("Orchestrator".to_string(), Below),
            ("Rotate staging certs".to_string(), Below),
            ("Migrate CI runners".to_string(), Below),
        ]
    );
    assert_eq!(
        titles(&workspace, &mut cx)[5..],
        ["Orchestrator", "Migrate CI runners"]
    );

    // The chevron unfolds and folds and opens nothing.
    click(&mut cx, handle, "project-fold-girard");
    assert_eq!(unfolded(&workspace, &mut cx), ["infra", "girard"]);
    assert!(
        titles(&workspace, &mut cx)
            .iter()
            .any(|t| t == "Sidebar redesign")
    );
    // Under girard too, what waits for you is listed again.
    let girard = rows(&workspace, &mut cx);
    let below = girard
        .iter()
        .position(|row| *row == ("Orchestrator".to_string(), Below))
        .unwrap();
    assert_eq!(
        girard[below..below + 3],
        [
            ("Orchestrator".to_string(), Below),
            ("SQLite analytics".to_string(), Below),
            ("Fix webview crash on resize".to_string(), Below),
        ]
    );
    cx.update(|cx| {
        let listed = workspace.read(cx).sidebar_sessions(cx);
        let once: std::collections::HashSet<_> = listed.iter().map(|s| s.entity_id()).collect();
        assert_eq!(once.len(), listed.len(), "each session once");
    });
    click(&mut cx, handle, "project-fold-infra");
    assert_eq!(unfolded(&workspace, &mut cx), ["girard"]);
    assert_eq!(
        cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
        Some("infra".to_string())
    );
    assert_eq!(store::load_settings().sidebar_unfolded, ["girard"]);

    // The keys walk the tree as it's drawn, top first.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.step_session(1, window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(
        cx.update(|cx| workspace.read(cx).settings.active_session.clone()),
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.automations
                .read(cx)
                .get("morning-brief")
                .map(|a| a.session_id.clone())
        })
    );
    // Opening one unfolds its project.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let session = w.session_by_id(&ids["Rotate staging certs"], cx).unwrap();
            w.activate(session, window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(unfolded(&workspace, &mut cx), ["girard", "infra"]);

    // The keys go on from the copy a waiting session was opened from: from
    // its row under the project to the row below that one, and from its
    // row on top to the next one there.
    let open = |cx: &mut HeadlessAppContext, row: (&str, RowPlace)| {
        let ix = rows(&workspace, cx)
            .iter()
            .position(|(title, place)| (title.as_str(), *place) == row)
            .unwrap();
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| w.open_nth_session(ix, window, cx));
        })
        .unwrap();
        settle(cx, handle);
        ix
    };
    let step = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| w.step_session(1, window, cx));
        })
        .unwrap();
        settle(cx, handle);
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.active.as_ref().map(|s| s.read(cx).record.title.clone())
        })
    };
    open(&mut cx, ("Rotate staging certs", Below));
    assert_eq!(step(&mut cx).as_deref(), Some("Migrate CI runners"));
    let top = open(&mut cx, ("Rotate staging certs", Top));
    let next = rows(&workspace, &mut cx)[top + 1].0.clone();
    assert_eq!(next, "API reference pass");
    assert_eq!(step(&mut cx), Some(next));
}

/// Every session row the tree draws, top to bottom, by title and place.
fn rows(workspace: &Entity<Workspace>, cx: &mut HeadlessAppContext) -> Vec<(String, RowPlace)> {
    cx.update(|cx| {
        workspace
            .read(cx)
            .sidebar_rows(cx)
            .iter()
            .map(|(s, place)| (s.read(cx).record.title.clone(), *place))
            .collect()
    })
}

/// A collapsed tile's menu keeps a long title inside its rows, cut short,
/// and every kind of row spans the menu, without a renderer.
#[::core::prelude::v1::test]
fn rail_menu_rows_fit_the_menu() {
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
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1240.), px(900.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap()
        .into();
    let workspace = workspace.unwrap();
    let folder = temp.path().to_path_buf();
    let long = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            seed(w, &folder, cx);
            let girard = w
                .projects
                .iter()
                .find(|p| p.id == "girard")
                .unwrap()
                .clone();
            let mut record = store::SessionRecord::new(&girard, store::AgentSetup::default());
            record.title = "When the sidebar is collapsed, some of the text overflows the \
                            menu items of a project's tile, past the edge of its menu"
                .into();
            let id = record.id.clone();
            w.sessions.push(cx.new(|cx| Session::new(record, cx)));
            automation(
                w,
                "Summarize every pull request merged this week into the release notes draft",
                Some("girard"),
                true,
                Status::Idle,
                cx,
            );
            w.settings.sidebar_collapsed = true;
            cx.notify();
            id
        })
    });
    settle(&mut cx, handle);
    // Inside the menu, as wide as its padding leaves: neither past its edge
    // nor shrunk to nothing.
    let spans = |cx: &mut HeadlessAppContext, row: String| {
        let (menu, row) = cx
            .update_window(handle, |_, window, _| {
                (
                    window.find("popup-menu").bounds(),
                    window.find(gpui_kit::SharedString::from(row)).bounds(),
                )
            })
            .unwrap();
        assert!(
            row.left() >= menu.left() && row.right() <= menu.right(),
            "the row stays inside the menu: {row:?} in {menu:?}"
        );
        assert!(
            row.size.width >= menu.size.width - px(40.),
            "the row spans the menu: {row:?} in {menu:?}"
        );
    };
    click(&mut cx, handle, "rail-project-girard");
    cx.advance_clock(Duration::from_millis(300));
    settle(&mut cx, handle);
    spans(&mut cx, format!("rail-menu-session-{long}"));
    spans(&mut cx, "rail-menu-kanban".into());
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(
            crate::keystroke("escape", cx.platform_info().os).unwrap(),
            cx,
        );
    })
    .unwrap();
    settle(&mut cx, handle);
    click(&mut cx, handle, "rail-automations");
    cx.advance_clock(Duration::from_millis(300));
    settle(&mut cx, handle);
    spans(
        &mut cx,
        "rail-menu-automation-summarize-every-pull-request-merged-this-week-into-the-release-notes-draft"
            .into(),
    );
}

/// What the code review of the tree found, without a renderer: renaming and
/// Automations end a search that hides the tree, a click in the name field
/// stays there, a project's row counts its sessions alone, and deleting an
/// automation opens the next one the tree lists.
#[::core::prelude::v1::test]
fn the_tree_keeps_out_of_its_own_way() {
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
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1240.), px(900.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap()
        .into();
    let workspace = workspace.unwrap();
    let folder = temp.path().to_path_buf();
    let ids = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            let ids = seed(w, &folder, cx);
            automation(w, "Zeta", Some("website"), true, Status::Working, cx);
            automation(w, "Girard nightly", Some("girard"), true, Status::Idle, cx);
            automation(w, "Middle", None, true, Status::Idle, cx);
            automation(w, "Alpha", None, false, Status::Idle, cx);
            cx.notify();
            ids
        })
    });
    settle(&mut cx, handle);
    let query = |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).sidebar_query(cx));
    let search = |cx: &mut HeadlessAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                w.sidebar_search
                    .update(cx, |input, cx| input.set_value(text, window, cx));
            });
        })
        .unwrap();
        settle(cx, handle);
    };
    let active = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.active.as_ref().map(|s| s.read(cx).record.title.clone())
        })
    };

    // A project's row counts its sessions, not the automation running in it,
    // which the tree lists at its foot.
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert_eq!(w.tree_row_summary("website", cx).working, 0);
        assert_eq!(w.tree_row_summary("girard", cx).working, 1);
    });

    // Automations from the palette ends a search, so the fold shows.
    search(&mut cx, "bug");
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.show_automations(window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(query(&mut cx), "");

    // Rename from a collapsed tile ends a search too, and leaves the folds be.
    search(&mut cx, "foo");
    cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.rename_project("docs".into(), window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(query(&mut cx), "");
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert!(!w.settings.sidebar_collapsed);
        assert!(w.renaming_project.is_some());
        assert!(!w.settings.sidebar_unfolded.contains(&"docs".to_string()));
    });
    // A click in its name field places the caret rather than open the board.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            let session = w.session_by_id(&ids["Sidebar redesign"], cx).unwrap();
            w.activate(session, window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    click(&mut cx, handle, "project-docs");
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert_eq!(w.settings.active_board, None);
        assert!(w.renaming_project.is_some());
    });

    // Deleting the open automation opens the next the tree lists, by what
    // it's up to rather than by name, and stays among the automations even
    // when the deleted one had a project.
    let open_automation = |cx: &mut HeadlessAppContext, id: &str| {
        let id = id.to_string();
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| {
                let session = w.automation_session(&id, cx).unwrap();
                w.activate(session, window, cx);
            });
        })
        .unwrap();
        settle(cx, handle);
    };
    let delete = |cx: &mut HeadlessAppContext, id: &str| {
        let id = id.to_string();
        cx.update_window(handle, |_, window, cx| {
            workspace.update(cx, |w, cx| w.delete_automation_now(&id, window, cx));
        })
        .unwrap();
        settle(cx, handle);
    };
    open_automation(&mut cx, "zeta");
    delete(&mut cx, "zeta");
    assert_eq!(active(&mut cx).as_deref(), Some("Girard nightly"));
    delete(&mut cx, "girard-nightly");
    assert_eq!(active(&mut cx).as_deref(), Some("Middle"));
    // The last one listed goes back to the one before it.
    open_automation(&mut cx, "alpha");
    delete(&mut cx, "alpha");
    assert_eq!(active(&mut cx).as_deref(), Some("Middle"));
}

/// Project and settings files from before the rail, and from when the
/// sidebar showed one project beside it, still load.
#[::core::prelude::v1::test]
fn old_files_still_load() {
    let settings: store::Settings =
        serde_json::from_str(r#"{"active_session": null, "sidebar_collapsed": true}"#).unwrap();
    assert!(settings.sidebar_unfolded.is_empty());
    assert!(settings.project_last_session.is_empty());
    let settings: store::Settings = serde_json::from_str(
        r#"{"active_session": null, "sidebar_panel": {"Project": "p"}, "sidebar_width": 320}"#,
    )
    .unwrap();
    assert!(settings.sidebar_unfolded.is_empty());
    assert!(!settings.automations_unfolded);
    assert_eq!(settings.sidebar_width, Some(320.));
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
            cx.bind_keys([crate::key_binding(
                cx,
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
                    window.dispatch_keystroke(
                        crate::keystroke(key, cx.platform_info().os).unwrap(),
                        cx,
                    );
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
            |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).open_project(cx));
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
        assert_eq!(panel(&mut cx).as_deref(), Some("girard"));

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
        assert_eq!(panel(&mut cx).as_deref(), Some("infra"));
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
        assert_eq!(panel(&mut cx).as_deref(), Some("website"));
        assert_eq!(
            cx.update(|cx| workspace.read(cx).settings.active_board.clone()),
            Some("website".to_string()),
            "a first visit shows the board"
        );

        // Automations is one of the places to go: the tree lists them, and
        // the main pane stays.
        press(&mut cx, crate::COMMAND_PALETTE_KEY);
        press(&mut cx, "a u t o m a t i o n s");
        press(&mut cx, "enter");
        assert!(cx.update(|cx| workspace.read(cx).settings.automations_unfolded));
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
                    window.dispatch_keystroke(
                        crate::keystroke(key, cx.platform_info().os).unwrap(),
                        cx,
                    );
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
                    w.open_project(cx),
                    w.settings.active_board.clone(),
                    w.active.as_ref().map(|s| s.read(cx).record.title.clone()),
                    w.settings.sidebar_collapsed,
                )
            })
        };
        let in_project = |id: &str| Some(id.to_string());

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
        // The last row is Automations, with no Done after it: its submenu
        // opens to the side.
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
        // Kanban comes first; the name above it can't be chosen.
        press(&mut cx, "down enter");
        assert_eq!(
            state(&mut cx),
            (in_project("infra"), Some("infra".to_string()), None, true),
            "Kanban opens, with the rail still collapsed"
        );
        assert!(menu(&mut cx).is_none());

        // Then a session, by keyboard: past Kanban, the Orchestrator.
        click(&mut cx, "rail-project-girard");
        press(&mut cx, "down down enter");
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
        press(&mut cx, "down enter");
        let chosen = state(&mut cx);
        // It belongs to the project in view, which stays the one open.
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

        // Expanded, a project's row opens its board at once, without a menu.
        cx.update(|cx| workspace.update(cx, |w, cx| w.toggle_sidebar(cx)));
        settle(&mut cx, handle);
        click(&mut cx, "project-infra");
        assert_eq!(
            state(&mut cx),
            (in_project("infra"), Some("infra".to_string()), None, false)
        );
        assert!(menu(&mut cx).is_none(), "no menu while expanded");
    }
}

/// What the code review found: the tree keeping its place, and the rail, list
/// and palette agreeing with what sessions are up to.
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
    let panel = |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).open_project(cx));
    let in_project = |id: &str| Some(id.to_string());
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

    // An automation opened leaves the folds as they are.
    open_session(&mut cx, ids["Sidebar redesign"].clone());
    assert_eq!(panel(&mut cx), in_project("girard"));
    let triage = automation_session(&mut cx, "flaky-test-triage");
    open_session(&mut cx, triage);
    assert_eq!(panel(&mut cx), in_project("girard"));

    // Folded, it still lists the automation that's open, and the keys reach it.
    assert!(cx.update(|cx| !workspace.read(cx).settings.automations_unfolded));
    let listed = titles(&workspace, &mut cx);
    assert!(listed.iter().any(|t| t == "Flaky test triage"));
    assert!(!listed.iter().any(|t| t == "Weekly release notes"));
    shoot(&mut cx, handle, "review-folded-automation");

    // Deleting it opens the next automation listed, though it had a project,
    // and what the project showed last stays what it remembers.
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
    cx.update(|cx| {
        let w = workspace.read(cx);
        let active = w.active.as_ref().unwrap().read(cx);
        assert_eq!(active.record.title, "Morning brief");
        assert_eq!(
            w.settings.project_last_session.get("girard"),
            Some(&ids["Sidebar redesign"])
        );
    });

    // Deleting one of no project moves to the next automation listed, not to
    // whichever project holds the first session.
    let infra_before = cx.update(|cx| {
        workspace
            .read(cx)
            .settings
            .project_last_session
            .get("infra")
            .cloned()
    });
    let brief = automation_session(&mut cx, "morning-brief");
    open_session(&mut cx, brief);
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.delete_automation_now("morning-brief", window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    let active = cx.update(|cx| {
        workspace
            .read(cx)
            .active
            .as_ref()
            .map(|s| s.read(cx).record.title.clone())
    });
    assert_eq!(active.as_deref(), Some("Weekly release notes"));
    // Deleting that one goes to its project's own view without rewriting what
    // the other projects remember.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.delete_automation_now("weekly-release-notes", window, cx);
        });
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(
        panel(&mut cx),
        in_project("girard"),
        "the automation's project"
    );
    assert_eq!(
        cx.update(|cx| workspace.read(cx).settings.active_session.clone()),
        Some(ids["Sidebar redesign"].clone())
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

    // A search survives opening a hit in another project, and keeps the keys
    // walking its hits.
    search(&mut cx, "CE");
    let hits = titles(&workspace, &mut cx);
    assert_eq!(
        hits,
        [
            "API reference pass",
            "Processes tool design",
            "Rotate staging certs"
        ]
    );
    open_session(&mut cx, ids["Rotate staging certs"].clone());
    assert_eq!(panel(&mut cx), in_project("infra"));
    assert_eq!(cx.update(|cx| workspace.read(cx).sidebar_query(cx)), "ce");
    assert_eq!(titles(&workspace, &mut cx), hits);
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.step_session(-1, window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(titles(&workspace, &mut cx), hits, "stepping keeps the hits");
    search(&mut cx, "");

    // An idle Done ticket isn't listed, even while it's open, and the keys
    // step from it into what is.
    open_session(&mut cx, ids["Theme toggle polish"].clone());
    let listed = titles(&workspace, &mut cx);
    assert!(
        !listed.iter().any(|t| t == "Theme toggle polish"),
        "{listed:?}"
    );
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.step_session(1, window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    let active = cx.update(|cx| {
        workspace
            .read(cx)
            .active
            .as_ref()
            .map(|s| s.read(cx).record.title.clone())
    });
    assert_eq!(active.as_ref(), listed.first(), "from the top");

    // A Done ticket with something going on is listed by that, not left out
    // while the rail reports it, and its spinner keeps turning.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| w.go_to_project("girard", window, cx));
    })
    .unwrap();
    settle(&mut cx, handle);
    set_status(&mut cx, &ids["SQL migration for flags"], Status::NeedsInput);
    let listed = titles(&workspace, &mut cx);
    assert!(
        listed.iter().any(|t| t == "SQL migration for flags"),
        "listed"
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
        cx.bind_keys([crate::key_binding(
            cx,
            crate::COMMAND_PALETTE_KEY,
            crate::OpenCommandPalette,
            None,
        )]);
        crate::register_palette_action(handle, &workspace.downgrade(), cx);
    });
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_keystroke(
            crate::keystroke(crate::COMMAND_PALETTE_KEY, cx.platform_info().os).unwrap(),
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
        window.dispatch_keystroke(
            crate::keystroke("escape", cx.platform_info().os).unwrap(),
            cx,
        );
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
        window.dispatch_keystroke(
            crate::keystroke("escape", cx.platform_info().os).unwrap(),
            cx,
        );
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
    assert!(unfolded(&workspace, &mut cx).contains(&"infra".to_string()));
    assert!(cx.update(|cx| workspace.read(cx).renaming_project.is_some()));
    shoot(&mut cx, handle, "review-rename-from-rail");
}

/// A ticket's code review sits under the ticket's row, in the tree, the keys,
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
            w.unfold_project("girard");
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
    // The Done ticket is left out with its review.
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

    // A ticket and its review count once on the rail, as in the tree.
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
    let badge_before = cx.update(|cx| crate::app_badge::shown(cx));
    assert!(badge_before > 0);
    set(&mut cx, &ticket_id, Status::NeedsInput);
    set(&mut cx, &reviewers["Processes tool design"], Status::Error);
    let both = summary(&mut cx);
    assert_eq!(both.waiting + both.failed, before.waiting + before.failed);
    let badge = cx.update(|cx| crate::app_badge::shown(cx));
    assert_eq!(badge, badge_before, "the app icon counts them once too");
    set(&mut cx, &ticket_id, Status::Idle);
    set(
        &mut cx,
        &reviewers["Processes tool design"],
        Status::NeedsInput,
    );

    // A review whose ticket is gone stays listed, so it can be deleted.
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
        titles(&workspace, &mut cx).contains(&"Review: Removed ticket".to_string()),
        "listed on its own"
    );
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert!(w.review_ticket(&orphan.read(cx).record).is_none());
    });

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
        assert_eq!(w.open_project(cx).as_deref(), Some("girard"));
        let last = w.settings.project_last_session.get("girard").unwrap();
        let last = w.session_by_id(last, cx).unwrap();
        assert_eq!(last.read(cx).record.title, "Sidebar redesign");
    });

    // Neither the idle Done ticket nor its review is ever listed.
    let titles_now = titles(&workspace, &mut cx);
    assert!(
        !titles_now.iter().any(|t| t.contains("SQL migration")),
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
    search(&mut cx, "SQL migration");
    assert!(
        titles(&workspace, &mut cx).is_empty(),
        "Done isn't searched"
    );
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

    // The row holds while the tree slides, so the main pane lays out once.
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

/// All Boards, without a renderer: its row under Home opens it in place of
/// Home and the boards, its lanes follow the tree's projects and count what
/// waits for you, folds stay folded, a full cell expands, its chips open
/// their ticket and drop where they're let go, within their lane only.
#[::core::prelude::v1::test]
fn all_boards_opens_from_the_tree_and_gives_way() {
    use crate::kanban::{Stage, Ticket};
    use gpui_kit::component::WindowExt as _;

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
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1600.), px(1000.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap()
        .into();
    let workspace = workspace.unwrap();
    let folder = temp.path().to_path_buf();
    // girard: five in Backlog, one In Progress waiting for an answer and one
    // Done; infra: one Backlog ticket.
    let tickets = cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            seed(w, &folder, cx);
            let project = |id: &str| w.projects.iter().find(|p| p.id == id).unwrap().clone();
            let (girard, infra) = (project("girard"), project("infra"));
            let mut tickets = Vec::new();
            for (project, stage, title) in [
                (&girard, Stage::Backlog, "One"),
                (&girard, Stage::Backlog, "Two"),
                (&girard, Stage::Backlog, "Three"),
                (&girard, Stage::Backlog, "Four"),
                (&girard, Stage::Backlog, "Five"),
                (&girard, Stage::Todo, "Queued"),
                (&girard, Stage::InProgress, "Started"),
                (&girard, Stage::Done, "Finished"),
                (&infra, Stage::Backlog, "Elsewhere"),
            ] {
                let mut ticket =
                    Ticket::new(project, title.into(), "Prompt".into(), Default::default());
                ticket.set_stage(stage);
                if stage == Stage::InProgress {
                    ticket.prepared = true;
                    ticket.initial_sent = true;
                    let mut record =
                        store::SessionRecord::new(project, store::AgentSetup::default());
                    record.id = ticket.session_id.clone();
                    record.title = title.into();
                    record.ticket = Some(stage.phase());
                    let session = cx.new(|cx| Session::new(record, cx));
                    session.update(cx, |s, _| s.preview_status(Status::NeedsInput));
                    w.sessions.push(session);
                }
                ticket.save().unwrap();
                tickets.push((title, ticket.id.clone()));
                w.workflow.tickets.push(ticket);
            }
            cx.notify();
            tickets
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>()
        })
    });
    let chip = |title: &str| -> &'static str {
        Box::leak(format!("overview-chip-{}", tickets[title]).into_boxed_str())
    };
    settle(&mut cx, handle);
    // The row counts what waits for you across the projects.
    let needs_you = cx.update(|cx| workspace.read(cx).needs_you_total(cx));
    assert_eq!(needs_you, 1);

    let lanes =
        |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).test_overview_lanes(cx));
    click(&mut cx, handle, "tree-all-boards");
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert!(w.settings.all_boards.open);
        assert!(!w.settings.home.open && !w.home_shown());
        assert_eq!(w.settings.active_board, None);
        assert!(w.active.is_none());
    });
    assert_eq!(
        lanes(&mut cx),
        [
            ("docs".to_string(), false, 0),
            ("girard".to_string(), false, 1),
            ("infra".to_string(), false, 0),
            ("website".to_string(), false, 0),
        ]
    );

    // The row's count is what the lanes' pills add up to.
    let pills: usize = lanes(&mut cx).iter().map(|lane| lane.2).sum();
    assert_eq!(
        cx.update(|cx| workspace.read(cx).needs_you_total(cx)),
        pills
    );

    // A fold stays.
    click(&mut cx, handle, "lane-toggle-infra");
    assert!(lanes(&mut cx)[2].1);
    assert_eq!(store::load_settings().all_boards.collapsed, ["infra"]);
    click(&mut cx, handle, "lane-toggle-infra");
    assert!(store::load_settings().all_boards.collapsed.is_empty());

    // Four chips, then the fifth behind "+1 more".
    let shown = |cx: &mut HeadlessAppContext, id: &'static str| {
        cx.update_window(handle, |_, window, _| window.try_find(id).is_some())
            .unwrap()
    };
    assert!(shown(&mut cx, chip("Four")));
    assert!(!shown(&mut cx, chip("Five")));
    click(&mut cx, handle, "lane-more-girard-0");
    assert!(shown(&mut cx, chip("Five")));

    // A chip dropped on the upper half of another lands before it; dropped on
    // another lane, it stays.
    let center = |cx: &mut HeadlessAppContext, id: &'static str| {
        cx.update_window(handle, |_, window, _| window.find(id).bounds())
            .unwrap()
    };
    let (from, to) = (center(&mut cx, chip("Three")), center(&mut cx, chip("One")));
    cx.update_window(handle, |_, window, cx| {
        window.drag(from.center(), to.origin + point(px(40.), px(4.)), cx)
    })
    .unwrap();
    settle(&mut cx, handle);
    let backlog = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            workspace.read(cx).workflow.board_orders["girard"]
                .column(Stage::Backlog)
                .to_vec()
        })
    };
    assert_eq!(
        backlog(&mut cx)[..2],
        [tickets["Three"].clone(), tickets["One"].clone()]
    );
    let (from, to) = (
        center(&mut cx, chip("Two")),
        center(&mut cx, chip("Elsewhere")),
    );
    let before = backlog(&mut cx);
    cx.update_window(handle, |_, window, cx| {
        window.drag(from.center(), to.center(), cx)
    })
    .unwrap();
    settle(&mut cx, handle);
    assert_eq!(backlog(&mut cx), before);
    cx.update(|cx| {
        let w = workspace.read(cx);
        let elsewhere = w.workflow.board_orders["infra"]
            .column(Stage::Backlog)
            .to_vec();
        assert_eq!(elsewhere, [tickets["Elsewhere"].clone()]);
    });

    // "+ New ticket" opens the ticket form.
    click(&mut cx, handle, "lane-new-girard");
    assert!(
        cx.update_window(handle, |_, window, cx| window.has_active_dialog(cx))
            .unwrap()
    );
    cx.update_window(handle, |_, window, cx| window.close_dialog(cx))
        .unwrap();
    settle(&mut cx, handle);

    // A started ticket's chip opens its conversation, in All Boards' place.
    click(&mut cx, handle, chip("Started"));
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert!(!w.settings.all_boards.open);
        let active = w.active.as_ref().map(|s| s.read(cx).id().to_string());
        let started = w
            .workflow
            .tickets
            .iter()
            .find(|t| t.id == tickets["Started"])
            .unwrap();
        assert_eq!(active.as_deref(), Some(started.session_id.as_str()));
    });

    // A board or Home gives way the same.
    click(&mut cx, handle, "tree-all-boards");
    cx.update(|cx| workspace.update(cx, |w, cx| w.open_board("infra", cx)));
    assert!(cx.update(|cx| !workspace.read(cx).settings.all_boards.open));
    click(&mut cx, handle, "tree-all-boards");
    cx.update(|cx| workspace.update(cx, |w, cx| w.open_home(cx)));
    cx.update(|cx| {
        let w = workspace.read(cx);
        assert!(!w.settings.all_boards.open && w.home_shown());
    });
    // And the palette opens it.
    cx.update_window(handle, |_, window, cx| {
        workspace.update(cx, |w, cx| {
            w.run_palette_target(crate::palette::Target::AllBoards, window, cx)
        })
    })
    .unwrap();
    assert!(cx.update(|cx| workspace.read(cx).all_boards_shown()));
}

/// Cmd/Ctrl+1 opens Home and Cmd/Ctrl+2 All Boards, from anywhere in the
/// window, without a renderer.
#[::core::prelude::v1::test]
fn home_and_all_boards_open_from_their_keys() {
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
    let handle: AnyWindowHandle = cx
        .open_window(size(px(1600.), px(1000.)), |window, cx| {
            let view = cx.new(|cx| Workspace::new(window, cx));
            workspace = Some(view.clone());
            cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
        })
        .unwrap()
        .into();
    let workspace = workspace.unwrap();
    cx.update(|cx| {
        cx.bind_keys(crate::navigation_bindings(cx));
        crate::register_navigation_actions(handle, &workspace.downgrade(), cx);
    });
    let mut press = |key: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_keystroke(crate::keystroke(key, cx.platform_info().os).unwrap(), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let w = workspace.read(cx);
            (w.home_shown(), w.all_boards_shown())
        })
    };
    assert_eq!(press(crate::OPEN_ALL_BOARDS_KEY), (false, true));
    assert_eq!(press(crate::OPEN_HOME_KEY), (true, false));
    assert_eq!(press(crate::OPEN_ALL_BOARDS_KEY), (false, true));
}

/// A ticket in `project`'s `stage`; a started one has its conversation, in
/// `status`.
fn board_ticket(
    w: &mut Workspace,
    project: &str,
    stage: crate::kanban::Stage,
    title: &str,
    status: Status,
    cx: &mut gpui_kit::Context<Workspace>,
) -> String {
    let project = w.projects.iter().find(|p| p.id == project).unwrap().clone();
    let mut ticket =
        crate::kanban::Ticket::new(&project, title.into(), "Prompt".into(), Default::default());
    ticket.set_stage(stage);
    if !stage.is_unstarted() && stage != crate::kanban::Stage::Done {
        ticket.prepared = true;
        ticket.initial_sent = true;
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.id = ticket.session_id.clone();
        record.title = title.into();
        record.ticket = Some(stage.phase());
        let session = cx.new(|cx| Session::new(record, cx));
        session.update(cx, |s, _| s.preview_status(status));
        w.sessions.push(session);
    }
    ticket.save().unwrap();
    let id = ticket.id.clone();
    w.workflow.tickets.push(ticket);
    id
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/sidebar-ui-test"]
fn all_boards_ui_preview() {
    use crate::kanban::Stage;
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        for width in [1540., 960.] {
            let temp = tempfile::tempdir().unwrap();
            let _data = store::TestDataDir::new(temp.path().join("data"));
            let (mut cx, handle, workspace) = open(mode, width, 900.);
            let folder = temp.path().to_path_buf();
            cx.update(|cx| {
                workspace.update(cx, |w, cx| {
                    seed(w, &folder, cx);
                    for (project, stage, title, status) in [
                        ("girard", Stage::Backlog, "Kanban of kanbans", Status::Idle),
                        ("girard", Stage::Backlog, "Figtree type ramp", Status::Idle),
                        (
                            "girard",
                            Stage::Backlog,
                            "Session export to Markdown",
                            Status::Idle,
                        ),
                        (
                            "girard",
                            Stage::Backlog,
                            "Rail keyboard navigation",
                            Status::Idle,
                        ),
                        (
                            "girard",
                            Stage::Backlog,
                            "Usage budget alerts",
                            Status::Idle,
                        ),
                        ("girard", Stage::Backlog, "Per-tab zoom", Status::Idle),
                        (
                            "girard",
                            Stage::Todo,
                            "Rail drag to reorder projects",
                            Status::Idle,
                        ),
                        (
                            "girard",
                            Stage::Planning,
                            "Per-project resource budgets",
                            Status::NeedsInput,
                        ),
                        (
                            "girard",
                            Stage::InProgress,
                            "WorkIQ brief sources",
                            Status::Working,
                        ),
                        (
                            "girard",
                            Stage::InProgress,
                            "Docked CEF DevTools",
                            Status::Error,
                        ),
                        (
                            "girard",
                            Stage::CodeReview,
                            "Configurable accent color",
                            Status::Idle,
                        ),
                        (
                            "girard",
                            Stage::Done,
                            "Ticket context menu delete",
                            Status::Idle,
                        ),
                        ("girard", Stage::Done, "MCP OAuth clients", Status::Idle),
                        ("infra", Stage::Backlog, "Webhook retries", Status::Idle),
                        ("infra", Stage::Todo, "Rotate staging certs", Status::Idle),
                        ("infra", Stage::Done, "OAuth device flow", Status::Idle),
                        (
                            "website",
                            Stage::Todo,
                            "Dark mode for the blog",
                            Status::Idle,
                        ),
                        ("website", Stage::CodeReview, "RSS feed", Status::Idle),
                    ] {
                        board_ticket(w, project, stage, title, status, cx);
                    }
                    // A folded lane; docs has no tickets.
                    w.settings.all_boards.collapsed = vec!["website".into()];
                    w.open_all_boards(cx);
                })
            });
            settle(&mut cx, handle);
            shoot(&mut cx, handle, &format!("all-boards-{appearance}-{width}"));
            click(&mut cx, handle, "lane-more-girard-0");
            shoot(
                &mut cx,
                handle,
                &format!("all-boards-expanded-{appearance}-{width}"),
            );
        }
    }
}
