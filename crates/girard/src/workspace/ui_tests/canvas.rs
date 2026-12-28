//! The canvas and its viewers.

use super::*;

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/canvas-ui-test"]
fn canvas_ui_preview() {
    use crate::workspace::canvas_panel::{MenuRow, add_menu_rows, tab_menu_rows};
    use crate::{canvas::CanvasTool, session::Session, store};
    let output = preview_output("canvas-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Canvas preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let (handle, workspace, ()) = cx.open_workspace_with((1240., 820.), |w, _window, cx| {
            let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
            record.role = crate::store::SessionRole::Orchestrator;
            record.title = "Orchestrator".into();
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session.clone());
            w.active = Some(session);
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_tabs.clear();
            w.settings.ui.canvas_open = false;
            cx.notify();
        });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            // Headless windows draw only on request: render until the tab
            // indicator's spring settles.
            cx.frames(handle, 10, Duration::from_millis(100));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        let tabs = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                workspace
                    .read(cx)
                    .settings
                    .ui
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
        assert!(cx.update(|cx| workspace.read(cx).settings.ui.canvas_open));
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
        assert!(!cx.update(|cx| workspace.read(cx).settings.ui.canvas_open));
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

/// A Markdown file shown in the canvas, in both appearances, before and after
/// it changes on disk.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/markdown-viewer-test"]
fn markdown_viewer_preview() {
    use crate::{session::Session, store};
    let output = preview_output("markdown-viewer-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Viewer preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let file = temp.path().join("report.md");
    std::fs::write(&file, MARKDOWN_FIXTURE).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        std::fs::write(&file, MARKDOWN_FIXTURE).unwrap();
        let mut cx = preview_cx(mode);
        let (handle, workspace, ()) = cx.open_workspace_with((1400., 1000.), |w, _window, cx| {
            let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
            record.title = "Report".into();
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session.clone());
            w.active = Some(session);
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_width = Some(760.);
        });
        let settle = |cx: &mut HeadlessAppContext| {
            cx.frames(handle, 3, Duration::from_millis(1100));
        };
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| {
                let scope = project.id.clone();
                assert!(w.open_markdown(scope.clone(), file.clone(), cx));
                // Opening it again reuses the tab.
                assert!(w.open_markdown(scope.clone(), file.clone(), cx));
                assert_eq!(w.settings.ui.canvas_tabs[&scope].tabs.len(), 1);
                assert!(w.settings.ui.canvas_open);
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

/// A conversation's pictures and diagrams in the image viewer, opened from a
/// Markdown image, zoomed, and stepped to a Mermaid diagram, in both
/// appearances.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/image-viewer-test"]
fn image_viewer_preview() {
    use crate::{session::Session, store};
    let output = preview_output("image-viewer-test");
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
        let mut cx = preview_cx(mode);
        let (handle, _view, ()) = cx.open_workspace_with((1400., 1000.), |w, _window, cx| {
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
                    w.settings.ui.active_board = None;
                    w.settings.ui.canvas_open = false;
                });
        let settle = |cx: &mut HeadlessAppContext| {
            cx.frames(handle, 3, Duration::from_millis(1100));
        };
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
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

/// A Diff tab on a checkout with staged, unstaged and untracked changes, in
/// both appearances; an edit shows up on the next poll.
#[test]
#[ignore = "requires Vulkan; runs git and writes screenshots under target/diff-test"]
fn diff_preview() {
    use crate::{canvas::CanvasTool, git::git, session::Session, store};
    let output = preview_output("diff-test");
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
        let mut cx = preview_cx(mode);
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
        // git runs on real threads: give it wall-clock time.
        let settle = |cx: &mut HeadlessAppContext, rounds: usize| {
            for _ in 0..rounds {
                std::thread::sleep(Duration::from_millis(50));
                cx.run_until_parked();
                cx.redraw(handle);
                cx.advance_clock(Duration::from_millis(150));
            }
        };
        let files = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                let viewer = &w
                    .canvas
                    .diff_viewers
                    .values()
                    .next()
                    .expect("a diff is open")
                    .view;
                viewer.read(cx).file_paths()
            })
        };

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("canvas-empty-Diff", cx);
        })
        .unwrap();
        settle(&mut cx, 20);
        let tabs = cx.update(|cx| workspace.read(cx).settings.ui.canvas_tabs[&project.id].clone());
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
        cx.save_shot(handle, output.join(format!("diff-{appearance}.png")));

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
    let output = preview_output("files-test");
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
        let mut cx = preview_cx(mode);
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
            w.settings.ui.canvas_width = Some(520.);
            cx.notify();
        });
        // git runs on real threads: give it wall-clock time.
        let settle = |cx: &mut HeadlessAppContext, rounds: usize| {
            for _ in 0..rounds {
                std::thread::sleep(Duration::from_millis(50));
                cx.run_until_parked();
                cx.redraw(handle);
                cx.advance_clock(Duration::from_millis(150));
            }
        };
        let explorer = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                let w = workspace.read(cx);
                w.canvas
                    .file_explorers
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
        let tabs = cx.update(|cx| workspace.read(cx).settings.ui.canvas_tabs[&project.id].clone());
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
        cx.save_shot(handle, output.join(format!("files-{appearance}.png")));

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
    let output = preview_output("todos-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Todos preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let now = chrono::Utc::now();
        let records: Vec<_> = ["Orchestrator", "Older ticket", "Newer ticket"]
            .into_iter()
            .enumerate()
            .map(|(ix, title)| {
                let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
                record.title = title.into();
                if ix == 0 {
                    record.role = crate::store::SessionRole::Orchestrator;
                }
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
        let (handle, workspace, ()) = cx.open_workspace_with((1000., 760.), |w, window, cx| {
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
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_open = false;
            cx.notify();
        });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 6, Duration::from_millis(100));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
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
                    .ui
                    .canvas_tabs
                    .entry(project.id.clone())
                    .or_default();
                tabs.ensure(crate::canvas::CanvasTool::Todos);
                let id = tabs.tabs[0].id.clone();
                tabs.select(&id);
                w.settings.ui.canvas_open = true;
                cx.notify();
            })
        });
        shot(&mut cx, "todos-canvas");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.settings.ui.canvas_open = false;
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

/// A code file in the canvas's Editor tab: highlighted, then edited (the
/// tab marks it unsaved), then changed on disk under the edits.
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/editor-ui-test"]
fn editor_preview() {
    use crate::{session::Session, store};
    let output = preview_output("editor-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Editor preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let file = temp.path().join("Dockerfile");
    let text = crate::containers::templates::default_dockerfile();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        std::fs::write(&file, &text).unwrap();
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            crate::code_editor::init(cx);
        });
        let (handle, workspace, ()) = cx.open_workspace_with((1400., 900.), |w, _window, cx| {
            let record = store::SessionRecord::new(&project, store::AgentSetup::default());
            let session = cx.new(|cx| Session::new(record, cx));
            w.sessions.push(session.clone());
            w.active = Some(session);
            w.settings.ui.active_board = None;
            w.settings.ui.canvas_width = Some(760.);
        });
        let settle = |cx: &mut HeadlessAppContext| {
            cx.frames(handle, 3, Duration::from_millis(1100));
        };
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |w, cx| {
                assert!(w.open_markdown(project.id.clone(), file.clone(), cx));
                let tabs = &w.settings.ui.canvas_tabs[&project.id].tabs;
                assert_eq!(tabs[0].tool, crate::canvas::CanvasTool::Editor);
            });
        })
        .unwrap();
        settle(&mut cx);
        cx.save_shot(handle, output.join(format!("editor-{appearance}.png")));
        cx.update_window(handle.into(), |_, window, cx| {
            let editor = workspace
                .read(cx)
                .canvas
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
        cx.save_shot(
            handle,
            output.join(format!("editor-unsaved-{appearance}.png")),
        );
        std::fs::write(&file, format!("{text}\nRUN echo changed by the agent\n")).unwrap();
        settle(&mut cx);
        cx.save_shot(
            handle,
            output.join(format!("editor-conflict-{appearance}.png")),
        );
    }
}

#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/subagents-ui-test"]
fn subagents_ui_preview() {
    use crate::{
        session::Session,
        store::{self, ChatItem},
    };
    use agent_core::{BackgroundTask, ContentBlock, Event, ToolResult};
    use serde_json::json;
    let output = preview_output("subagents-ui-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Subagents preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let assistant = |parent: Option<&str>, content: Vec<ContentBlock>| Event::Assistant {
        message_id: None,
        parent_tool_use_id: parent.map(str::to_string),
        content,
    };
    let tool = |id: &str, name: &str, input: serde_json::Value| ContentBlock::ToolUse {
        id: id.into(),
        name: name.into(),
        input,
    };
    let done = |parent: Option<&str>, id: &str, content: &str, is_error: bool| Event::ToolResults {
        parent_tool_use_id: parent.map(str::to_string),
        results: vec![ToolResult {
            tool_use_id: id.into(),
            content: content.into(),
            images: vec![],
            is_error,
            patch: None,
        }],
    };
    let events = vec![
        assistant(None, vec![ContentBlock::Text("I'll find where tokens are checked, review the token API and write the tests in parallel.".into())]),
        assistant(None, vec![
            tool("plan", "Agent", json!({"subagent_type": "Plan", "description": "Review the token API", "prompt": "Review the session token API and propose the change."})),
            tool("explore", "Agent", json!({"subagent_type": "Explore", "description": "Find where session tokens are checked", "prompt": "Find where session tokens are checked and how they expire today.", "model": "haiku"})),
            tool("tests", "Agent", json!({"subagent_type": "general-purpose", "description": "Write expiry tests", "prompt": "Write integration tests for session expiry in crates/api/tests. Cover an expired token, a token renewed within the grace window, and clock skew. Run them and report failures.", "run_in_background": true})),
        ]),
        assistant(Some("plan"), vec![tool("p1", "Read", json!({"file_path": "crates/api/src/auth/session.rs"}))]),
        done(Some("plan"), "p1", "pub struct Session { … }", false),
        assistant(Some("plan"), vec![ContentBlock::Text("Expiry belongs in the session row.".into())]),
        done(None, "plan", "1. Add expires_at to the session row\n2. Check it in the middleware\n3. Renew within a grace window", false),
        assistant(Some("explore"), vec![ContentBlock::Thinking("The middleware probably reads the token from the cookie.".into()), tool("e1", "Glob", json!({"pattern": "crates/api/**/*token*.rs"}))]),
        done(Some("explore"), "e1", "crates/api/src/auth/token.rs", false),
        assistant(Some("explore"), vec![tool("e2", "Read", json!({"file_path": "crates/api/src/auth/session.rs"}))]),
        done(Some("explore"), "e2", "…", false),
        assistant(Some("explore"), vec![tool("e3", "Grep", json!({"pattern": "session_token"}))]),
        done(None, "tests", "Async agent launched successfully.\nagentId: a7f3", false),
        Event::BackgroundTasks(vec![BackgroundTask { id: "a7f3".into(), kind: "local_agent".into(), description: "Write expiry tests".into() }]),
        assistant(Some("tests"), vec![ContentBlock::Thinking("The middleware reads expires_at from the session row, so the tests can fake time with the Clock trait.".into()), tool("t1", "Read", json!({"file_path": "crates/api/src/clock.rs"}))]),
        done(Some("tests"), "t1", "pub trait Clock { … }", false),
        assistant(Some("tests"), vec![tool("t2", "Write", json!({"file_path": "crates/api/tests/session_expiry.rs", "content": "use api::*;\n".repeat(118)}))]),
        done(Some("tests"), "t2", "File created", false),
        assistant(Some("tests"), vec![tool("t3", "Bash", json!({"command": "cargo test -p api auth::"}))]),
        done(Some("tests"), "t3", "test auth::expired_token_is_rejected ... ok\ntest auth::renewal_in_grace_window ... FAILED\n  left: Status(401)  right: Status(200)", true),
        assistant(Some("tests"), vec![ContentBlock::Text("The grace-window test fails because renewal checks expiry before the grace period. Fixing the fixture, not the middleware.".into()), tool("t4", "Bash", json!({"command": "cargo test -p api auth::"}))]),
        Event::OutputTokens { parent_tool_use_id: Some("tests".into()), tokens: 18_400 },
    ];
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = preview_cx(mode);
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.title = "Add session expiry to auth middleware".into();
        record.items = crate::transcript::Transcript::from(vec![ChatItem::User {
            text: "Add expiry to session tokens and cover it with tests.".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        }]);
        let events = events.clone();
        let (handle, workspace, session) =
            cx.open_workspace_with((1300., 820.), |w, window, cx| {
                let session = cx.new(|cx| Session::new(record, cx));
                w._subscriptions
                    .extend(Workspace::watch_session(&session, window, cx));
                w.sessions.push(session.clone());
                w.active = Some(session.clone());
                w.settings.ui.active_board = None;
                w.settings.ui.canvas_open = false;
                session.update(cx, |s, cx| {
                    s.preview_status(crate::session::Status::Working);
                    s.preview_events(events, cx);
                });
                cx.notify();
                session
            });
        let shot = |cx: &mut HeadlessAppContext, name: &str| {
            cx.frames(handle, 6, Duration::from_millis(100));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
        };
        shot(&mut cx, "chips");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.subagent_peek = Some("explore".into());
                cx.notify();
            })
        });
        shot(&mut cx, "peek");
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.subagent_peek = None;
                w.show_subagent(&session, Some("tests".into()), cx);
            })
        });
        shot(&mut cx, "inspector");
        let tab = cx.update(|cx| {
            let w = workspace.read(cx);
            let scope = w.canvas_scope(cx);
            w.settings.ui.canvas_tabs[&scope]
                .active_tab()
                .cloned()
                .unwrap()
        });
        assert_eq!(tab.tool, crate::canvas::CanvasTool::Subagents);
        let selected = cx.update(|cx| {
            workspace.read(cx).canvas.subagent_panels[&tab.id]
                .read(cx)
                .selected()
                .map(str::to_string)
        });
        assert_eq!(selected.as_deref(), Some("tests"));
        cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.show_subagent(&session, Some("plan".into()), cx)
            })
        });
        shot(&mut cx, "inspector-done");
    }
}

/// Inspect picks a subagent once: a row clicked afterwards stays selected,
/// and "All in canvas" clears the pick.
#[test]
fn inspecting_a_subagent_leaves_later_row_clicks_alone() {
    use crate::{session::Session, store};
    use agent_core::{ContentBlock, Event};
    use serde_json::json;
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Subagents".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let launch = |id: &str, kind: &str| ContentBlock::ToolUse {
        id: id.into(),
        name: "Agent".into(),
        input: json!({"subagent_type": kind, "description": kind, "prompt": kind}),
    };
    let events = vec![Event::Assistant {
        message_id: None,
        parent_tool_use_id: None,
        content: vec![launch("explore", "Explore"), launch("tests", "Plan")],
    }];
    let mut cx = plain_cx();
    let record = store::SessionRecord::new(&project, store::AgentSetup::default());
    let (handle, workspace, session) = cx.open_workspace_with((1300., 820.), |w, window, cx| {
        let session = cx.new(|cx| Session::new(record, cx));
        w._subscriptions
            .extend(Workspace::watch_session(&session, window, cx));
        w.sessions.push(session.clone());
        w.active = Some(session.clone());
        w.settings.ui.active_board = None;
        w.settings.ui.canvas_open = false;
        session.update(cx, |s, cx| {
            s.preview_status(crate::session::Status::Working);
            s.preview_events(events, cx);
        });
        cx.notify();
        session
    });
    let settle = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.redraw(handle);
        cx.run_until_parked();
    };
    let panel = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            let w = workspace.read(cx);
            let scope = w.canvas_scope(cx);
            let tab = w.settings.ui.canvas_tabs[&scope]
                .active_tab()
                .cloned()
                .unwrap();
            assert_eq!(tab.tool, crate::canvas::CanvasTool::Subagents);
            w.canvas.subagent_panels[&tab.id].clone()
        })
    };
    let selected = |cx: &mut HeadlessAppContext| {
        let panel = panel(cx);
        cx.update(|cx| panel.read(cx).selected().map(str::to_string))
    };
    settle(&mut cx);
    cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.show_subagent(&session, Some("tests".into()), cx)
        })
    });
    settle(&mut cx);
    assert_eq!(selected(&mut cx).as_deref(), Some("tests"));

    let shown = panel(&mut cx);
    cx.update(|cx| shown.update(cx, |p, cx| p.select("explore".into(), cx)));
    settle(&mut cx);
    settle(&mut cx);
    assert_eq!(selected(&mut cx).as_deref(), Some("explore"));

    cx.update(|cx| workspace.update(cx, |w, cx| w.show_subagent(&session, None, cx)));
    settle(&mut cx);
    assert_eq!(selected(&mut cx), None);
}

/// An agent opens a document in its canvas, reads it page by page, and is
/// told what is wrong with a damaged one, which opens no tab.
#[test]
fn agents_open_and_read_documents() {
    use crate::local_server::ToolCall;
    use crate::office::fixtures;
    use crate::workspace::{OfflineWorkspaces, peer_mcp::PeerReply};
    use crate::{session::Session, store};
    use futures::FutureExt as _;

    let _offline = OfflineWorkspaces::new();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Documents".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    std::fs::write(
        temp.path().join("sales.xlsx"),
        fixtures::xlsx(&[("A1", "Region"), ("B1", "7")]),
    )
    .unwrap();
    std::fs::write(temp.path().join("broken.docx"), "not a document").unwrap();
    let mut cx = plain_cx();
    let (handle, workspace, caller) = cx.open_workspace_with((1000., 700.), |w, _, cx| {
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.cwd = project.path.clone();
        let id = record.id.clone();
        let session = cx.new(|cx| Session::new(record, cx));
        w.sessions.push(session.clone());
        w.active = Some(session);
        w.settings.ui.active_board = None;
        id
    });
    let mut call = |call: ToolCall| {
        let reply = cx
            .update_window(handle.into(), |_, _, cx| {
                workspace.update(cx, |w, cx| w.peer_call(&caller, call, false, cx))
            })
            .unwrap();
        let PeerReply::Later(answer) = reply else {
            panic!("documents are read off the main thread");
        };
        cx.run_until_parked();
        let result = answer.now_or_never().expect("an answer");
        let tabs = cx.update(|cx| {
            let w = workspace.read(cx);
            let tabs = w.settings.ui.canvas_tabs.get(&project.id);
            tabs.map(|t| t.tabs.clone()).unwrap_or_default()
        });
        (result, tabs)
    };
    let open = |path: &str| ToolCall::OpenDocument { path: path.into() };

    let (failed, tabs) = call(open("broken.docx"));
    assert!(failed.unwrap_err().contains("damaged"));
    assert!(tabs.is_empty());
    let (missing, _) = call(open("gone.docx"));
    assert!(missing.unwrap_err().contains("No file at"));

    for _ in 0..2 {
        let (opened, tabs) = call(open("sales.xlsx"));
        let opened = opened.unwrap();
        assert_eq!(opened["kind"], "excel");
        assert_eq!(opened["visible"], true);
        assert_eq!(opened["summary"]["sheets"][0]["columns"], 2);
        assert_eq!(tabs.len(), 1, "opening it again reuses the tab");
        assert_eq!(tabs[0].tool, crate::canvas::CanvasTool::Office);
    }

    let read = |offset| ToolCall::ReadDocument {
        path: "sales.xlsx".into(),
        offset,
        max_chars: 10,
    };
    let (first, _) = call(read(0));
    let first = first.unwrap();
    assert_eq!(first["text"], "## Sheet: ");
    assert_eq!(first["next_offset"], 10);
    let (rest, _) = call(read(10_000));
    assert_eq!(rest.unwrap()["next_offset"], serde_json::Value::Null);
}

/// A sandboxed agent stays confined to its folder however its sandbox was
/// changed since: gone, or taken from an agent still running in it.
#[test]
fn contained_agents_read_no_documents_elsewhere() {
    use crate::local_server::ToolCall;
    use crate::workspace::{OfflineWorkspaces, peer_mcp::PeerReply};
    use crate::{agents, office::fixtures, session::Session, store};
    use futures::FutureExt as _;

    let _offline = OfflineWorkspaces::new();
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let folder = temp.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    let private = temp.path().join("private.docx");
    std::fs::write(&private, fixtures::docx(&["Secret"])).unwrap();
    let project = store::ProjectRecord::new("Documents".into(), folder);
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let agent = |sandbox: Option<&str>| {
        let config = agents::AgentConfig {
            name: sandbox.unwrap_or("free").into(),
            harness: agent_core::HarnessKind::ClaudeCode,
            provider: "claude".into(),
            model: "opus".into(),
            effort: None,
            girard_tools: None,
            mcp_servers: None,
            skills: None,
            sandbox: sandbox.map(String::from),
        };
        agents::create(config, None).unwrap()
    };
    let (free, orphaned) = (agent(None), agent(Some("deleted")));
    let mut cx = plain_cx();
    cx.update(agents::init);
    for (agent, contained, reads) in [
        (&free, false, true),
        (&free, true, false),
        (&orphaned, false, false),
    ] {
        let (handle, workspace, caller) = cx.open_workspace_with((1000., 700.), |w, _, cx| {
            let setup = store::AgentSetup {
                agent: Some(agent.clone()),
                ..Default::default()
            };
            let mut record = store::SessionRecord::new(&project, setup);
            record.cwd = project.path.clone();
            let id = record.id.clone();
            let session = cx.new(|cx| Session::new(record, cx));
            session.update(cx, |s, _| s.pretend_to_run(contained));
            w.sessions.push(session);
            id
        });
        let call = ToolCall::ReadDocument {
            path: private.to_string_lossy().into(),
            offset: 0,
            max_chars: 100,
        };
        let reply = cx
            .update_window(handle.into(), |_, _, cx| {
                workspace.update(cx, |w, cx| w.peer_call(&caller, call, false, cx))
            })
            .unwrap();
        let PeerReply::Later(answer) = reply else {
            panic!("documents are read off the main thread");
        };
        cx.run_until_parked();
        let answer = answer.now_or_never().expect("an answer");
        match answer {
            Ok(answer) => assert!(reads && answer["text"].as_str().unwrap().contains("Secret")),
            Err(e) => assert!(
                !reads && e.contains("outside your working directory"),
                "{e}"
            ),
        }
    }
}

/// Office documents in the canvas, before and after they change, in both
/// appearances.
#[test]
#[ignore = "requires Vulkan; writes target/office-viewer-test"]
fn office_viewer_preview() {
    use crate::office::fixtures;
    use crate::{session::Session, store};

    let output = preview_output("office-viewer-test");
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Office preview".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let documents = [
        (
            "report.docx",
            fixtures::docx(&["Quarterly report", "Revenue grew by $5 million."]),
            fixtures::docx(&["Quarterly report", "Revised: revenue grew by $6 million."]),
        ),
        (
            "sales.xlsx",
            fixtures::xlsx(&[
                ("A1", "Region"),
                ("B1", "Total"),
                ("A2", "North"),
                ("B2", "1200"),
            ]),
            fixtures::xlsx(&[
                ("A1", "Region"),
                ("B1", "Total"),
                ("A2", "South"),
                ("B2", "3400"),
            ]),
        ),
        (
            "deck.pptx",
            fixtures::pptx("Roadmap", "Welcome everyone."),
            fixtures::pptx("New roadmap", "Thank everyone."),
        ),
    ];
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        for (name, before, after) in &documents {
            let file = temp.path().join(name);
            std::fs::write(&file, before).unwrap();
            let mut cx = preview_cx(mode);
            let (handle, workspace, ()) = cx.open_workspace_with((1400., 900.), |w, _, cx| {
                let record = store::SessionRecord::new(&project, store::AgentSetup::default());
                let session = cx.new(|cx| Session::new(record, cx));
                w.sessions.push(session.clone());
                w.active = Some(session);
                w.settings.ui.active_board = None;
                w.settings.ui.canvas_width = Some(700.);
            });
            cx.update_window(handle.into(), |_, _, cx| {
                workspace.update(cx, |w, cx| {
                    assert!(w.open_markdown(project.id.clone(), file.clone(), cx));
                });
            })
            .unwrap();
            for (step, bytes) in [("opened", None), ("changed", Some(after))] {
                if let Some(bytes) = bytes {
                    std::fs::write(&file, bytes).unwrap();
                }
                cx.frames(handle, 3, Duration::from_millis(1100));
                let shot = cx.capture_screenshot(handle.into()).unwrap();
                assert_canvas_drawn(&shot, name);
                shot.save(output.join(format!("{name}-{step}-{appearance}.png")))
                    .unwrap();
            }
        }
    }
}
