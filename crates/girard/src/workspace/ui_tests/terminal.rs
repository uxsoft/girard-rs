//! The terminal, what runs in it, and the Processes tool.

use super::*;

/// A terminal tab running the user's shell, in both appearances. Typed keys
/// reach the shell, including Ctrl chords Girard otherwise binds.
#[test]
#[ignore = "requires Vulkan; starts a shell and writes screenshots under target/terminal-test"]
fn terminal_preview() {
    use crate::{canvas::CanvasTool, session::Session, store};
    use gpui_kit::{Keystroke, Modifiers};
    use std::{cell::Cell, rc::Rc};
    let output = preview_output("terminal-test");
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
        let mut cx = preview_cx(mode);
        let sidebar_toggled = Rc::new(Cell::new(false));
        cx.update(|cx| {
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
        let (handle, workspace, ()) = cx.open_workspace_with((1240., 820.), |w, _window, cx| {
            let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
            record.role = crate::store::SessionRole::Orchestrator;
            record.title = "Orchestrator".into();
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session.clone());
            w.active = Some(session);
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_tabs.clear();
            w.settings.ui.canvas_open = true;
            w.settings.ui.canvas_width = Some(620.);
            cx.notify();
        });
        // The shell runs on real threads: give it wall-clock time.
        let settle = |cx: &mut HeadlessAppContext, rounds: usize| {
            for _ in 0..rounds {
                std::thread::sleep(Duration::from_millis(100));
                cx.run_until_parked();
                cx.redraw(handle);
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
                let terminal = w
                    .canvas
                    .terminals
                    .values()
                    .next()
                    .expect("a terminal is open");
                terminal.view.read(cx).screen_text()
            })
        };

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-empty-Terminal", cx);
        })
        .unwrap();
        settle(&mut cx, 30);
        let tabs = cx.update(|cx| workspace.read(cx).settings.ui.canvas_tabs[&project.id].clone());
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
            let terminal = w.canvas.terminals.values().next().unwrap();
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
        cx.save_shot(handle, output.join(format!("terminal-{appearance}.png")));

        // A bigger font from Settings → General fits fewer cells.
        let grid = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                let terminal = w.canvas.terminals.values().next().unwrap();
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
        cx.save_shot(
            handle,
            output.join(format!("terminal-{appearance}-large.png")),
        );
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
    let mut cx = drawing_cx();
    cx.update(|cx| {
        crate::canvas::terminal::init(cx, &[]);
    });
    let (handle, workspace, ()) = cx.open_workspace_with((1240., 820.), |w, _window, cx| {
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.title = "Launch".into();
        let session = cx.new(|cx| Session::new(record, cx));
        w.sessions.push(session.clone());
        w.active = Some(session);
        w.settings.ui.active_board = None;
        w.settings.ui.canvas_tabs.clear();
        w.settings.ui.canvas_open = false;
        cx.notify();
    });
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
                .ui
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
                .canvas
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
    assert!(cx.update(|cx| workspace.read(cx).settings.ui.canvas_open));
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
            if let Some(tabs) = w.settings.ui.canvas_tabs.get_mut(&project.id) {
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
                let screen = w.canvas.terminals.values().next().unwrap().view.read(cx);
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
    let first = cx.update(|cx| {
        workspace
            .read(cx)
            .canvas
            .terminals
            .keys()
            .next()
            .unwrap()
            .clone()
    });
    let screen = |cx: &mut HeadlessAppContext, tab: &str| {
        cx.update(|cx| {
            let w = workspace.read(cx);
            w.canvas.terminals[tab].view.read(cx).screen_text()
        })
    };
    cx.update(|cx| {
        workspace.read(cx).canvas.terminals[&first]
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
        w.canvas.terminals[&second.0]
            .view
            .read(cx)
            .type_text("\x1a")
    });
    settle(&mut cx, 5);
    cx.update(|cx| {
        let w = workspace.read(cx);
        w.canvas.terminals[&second.0]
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
    let mut cx = drawing_cx();
    cx.update(|cx| {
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
    let output = preview_output("processes-ui-test");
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
        let mut cx = preview_cx(mode);
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.id = ticket.session_id.clone();
        record.title = ticket.title.clone();
        record.cwd = ticket.worktree.clone();
        let (handle, workspace, ()) = cx.open_workspace_with((1400., 820.), |w, _window, cx| {
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session);
            w.workflow.tickets = vec![ticket.clone()];
            w.settings.ui.active_board = Some(project.id.clone());
            w.settings.ui.canvas_width = Some(700.);
            cx.notify();
        });
        let settle = |cx: &mut HeadlessAppContext| {
            cx.frames(handle, 6, Duration::from_millis(100));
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
                w.canvas.processes.values().next().cloned()
            })
        };

        // The failed merge's link opens the tab on the ticket.
        cx.update(|cx| workspace.update(cx, |w, cx| w.show_ticket_processes(&ticket.id, cx)));
        let canvas = shot(&mut cx, "processes");
        assert_canvas_drawn(&canvas, "Processes");
        cx.update(|cx| {
            let w = workspace.read(cx);
            let tabs = &w.settings.ui.canvas_tabs[&project.id];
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

/// Cmd/Ctrl+Shift+Enter moves the conversation's ticket and Cmd/Ctrl+Shift+R
/// opens its code review, except in a focused terminal or web page, whose
/// programs and pages use them themselves.
#[test]
fn the_terminal_and_web_pages_keep_the_ticket_keys() {
    use crate::canvas::{browser, terminal};
    use gpui_kit::KeyContext;
    let mut cx = plain_cx();
    cx.update(|cx| {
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
    let tabs = w.settings.ui.canvas_tabs.entry(scope.to_string());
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
    use crate::workspace::canvas_panel::{MenuRow, tab_menu_rows};
    use crate::{canvas::CanvasTool, store};
    use gpui_kit::{MouseButton, Pixels, Point};
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let folder = temp.path().join("girard");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("notes.txt");
    std::fs::write(&file, "One\n").unwrap();
    let project = store::ProjectRecord::new("Girard".into(), folder.clone());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = plain_cx();
    cx.update(|cx| {
        crate::code_editor::init(cx);
        crate::canvas::terminal::font::init(cx);
        cx.bind_keys(crate::app_bindings(cx));
        crate::canvas::terminal::init(cx, crate::TERMINAL_APP_KEYS);
        crate::canvas::browser::init(cx);
    });
    let (mut diff, mut editor) = (None, None);
    let (handle, workspace, ()) = cx.open_workspace_with((1600., 720.), |w, window, cx| {
        let record = store::SessionRecord::new(&project, store::AgentSetup::default());
        let session = w.add_test_session(record, window, cx);
        w.active = Some(session);
        w.settings.ui.active_board = None;
        w.settings.ui.canvas_open = true;
        // Room for every tab in the strip.
        w.settings.ui.canvas_width = Some(700.);
        w.settings.ui.canvas_tabs.clear();
        let tabs = w
            .settings
            .ui
            .canvas_tabs
            .entry(project.id.clone())
            .or_default();
        tabs.add(CanvasTool::Todos);
        editor = Some(tabs.open_file(CanvasTool::Editor, file.clone()));
        diff = Some(tabs.add_at(CanvasTool::Diff, folder.clone()));
        cx.notify();
    });
    let (diff, editor) = (diff.unwrap(), editor.unwrap());
    let draw = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.redraw(handle);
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
            let tabs = workspace.read(cx).settings.ui.canvas_tabs.get(&project.id);
            tabs.map_or(Vec::new(), |t| t.tabs.iter().map(|t| t.tool).collect())
        })
    };
    // Whether focus is in the canvas, and on the canvas itself.
    let focus = |cx: &mut HeadlessAppContext| {
        cx.update_window(handle.into(), |_, window, cx| {
            let canvas = workspace.read(cx).canvas.focus.clone();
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
        let tabs = &workspace.read(cx).settings.ui.canvas_tabs[&project.id].tabs;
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
        let editor = workspace.read(cx).canvas.file_editors[&editor].clone();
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
        |cx: &mut HeadlessAppContext| cx.update(|cx| workspace.read(cx).settings.ui.canvas_open);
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
            let canvas = w.canvas.focus.clone();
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
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let project = store::ProjectRecord::new("Girard".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = plain_cx();
    cx.update(|cx| {
        crate::canvas::terminal::font::init(cx);
        cx.bind_keys(crate::app_bindings(cx));
        crate::canvas::terminal::init(cx, crate::TERMINAL_APP_KEYS);
    });
    let mut terminal = None;
    let (handle, workspace, ()) = cx.open_workspace_with((1100., 720.), |w, window, cx| {
        w.settings.ui.active_board = Some(project.id.clone());
        w.settings.ui.canvas_open = true;
        w.settings.ui.canvas_tabs.clear();
        let opened = open_test_terminal(w, &project.id, temp.path(), window, cx);
        terminal = Some(opened.1);
    });
    let terminal = terminal.unwrap();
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
                w.canvas.terminals.len(),
                w.canvas.focus.contains_focused(window, cx),
                w.canvas.focus.is_focused(window),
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
    let mut cx = plain_cx();
    cx.update(|cx| {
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
