use super::*;
use crate::store::{AgentSetup, ProjectRecord, SessionRecord};
use gpui_kit::component::input::{Textarea, TextareaState};
use std::{cell::Cell, prelude::v1::test};

thread_local! {
    pub(super) static RENDERS: Cell<usize> = const { Cell::new(0) };
    pub(super) static TRACKED: Cell<Option<EntityId>> = const { Cell::new(None) };
}

#[test]
fn merge_details_preserve_full_content_and_hide_only_terminal_marker() {
    let text = format!(
        "{}\n<girard_merge_ready/> \n",
        "Long response ".repeat(1000)
    );
    assert_eq!(
        merge_message_body(&text, ChatPresentation::MergeInstructions),
        text
    );
    assert_eq!(
        merge_message_body(&text, ChatPresentation::MergeReady),
        "Long response ".repeat(1000).trim_end()
    );
    assert_eq!(
        merge_message_body("<girard_merge_ready/>", ChatPresentation::MergeReady),
        ""
    );
    let quoted = "Mention <girard_merge_ready/> in your explanation.";
    assert_eq!(
        merge_message_body(quoted, ChatPresentation::MergeReady),
        quoted
    );
}

#[gpui_kit::test]
fn merge_disclosure_supports_keyboard_and_read_only_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let project = ProjectRecord::new("Test".into(), "/tmp".into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.ticket = Some(crate::session::TicketPhase::Done);
    record.items.push(ChatItem::Assistant {
        text: "Ready. <girard_merge_ready/>".into(),
        presentation: Some(ChatPresentation::MergeReady),
    });
    let (session, cx) = cx.add_window_view(|_, cx| Session::new(record, cx));
    cx.update(|window, cx| {
        assert!(session.read(cx).read_only());
        assert!(session.read(cx).expanded.is_empty());
        window.draw(cx).clear(cx);
        window.focus_next(cx);
        window.draw(cx).clear(cx);
    });
    for (key, expanded) in [("enter", true), ("space", false)] {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.update(|window, cx| {
            assert_eq!(session.read(cx).expanded.contains(&0), expanded);
            window.draw(cx).clear(cx);
        });
    }
}

struct TypingFixture {
    session: Entity<Session>,
    composer: Entity<TextareaState>,
    cached: bool,
}

impl Render for TypingFixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let transcript = if self.cached {
            transcript(&self.session)
        } else {
            div().flex_1().min_h_0().child(self.session.clone())
        };
        v_flex()
            .size_full()
            .child(transcript)
            .child(Textarea::new(&self.composer))
    }
}

struct TranscriptFixture {
    session: Entity<Session>,
}

impl Render for TranscriptFixture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        v_flex().size_full().child(transcript(&self.session))
    }
}

/// Presses at `from`, drags to `to` and releases, as a mouse would.
fn drag(window: &mut Window, cx: &mut App, from: Point<Pixels>, to: Point<Pixels>) {
    use gpui_kit::test::TestWindowExt as _;
    window.dispatch_event(
        MouseDownEvent {
            button: MouseButton::Left,
            position: from,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
    window.dispatch_event(
        MouseMoveEvent {
            position: to,
            pressed_button: Some(MouseButton::Left),
            modifiers: Modifiers::default(),
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
    window.dispatch_event(
        MouseUpEvent {
            button: MouseButton::Left,
            position: to,
            modifiers: Modifiers::default(),
            click_count: 1,
        }
        .to_platform_input(),
        cx,
    );
    window.render_frame(cx);
}

#[gpui_kit::test]
fn card_and_notice_text_is_selectable(cx: &mut TestAppContext) {
    use gpui_kit::base::TextSelection;
    use gpui_kit::test::TestWindowExt as _;
    cx.update(gpui_kit::init);
    let project = ProjectRecord::new("Test".into(), "/tmp".into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.items.push(ChatItem::Notice {
        kind: NoticeKind::Info,
        text: "A notice worth copying".into(),
        action: None,
    });
    record.items.push(ChatItem::Permission {
        request_id: "1".into(),
        tool_name: "Bash".into(),
        input: serde_json::json!({ "command": "ls" }),
        reason: Some("A reason worth copying".into()),
        suggestions: Value::Null,
        mcp_server: None,
        decision: Decision::Pending,
    });
    let window = cx.add_window(|window, cx| {
        let session = cx.new(|cx| Session::new(record, cx));
        let view = cx.new(|_| TranscriptFixture { session });
        gpui_kit::base::Root::new(view, window, cx)
    });
    let cx = &mut VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    // Drag across every line of the transcript, collecting what each selects.
    let selections = cx.update(|window, cx| {
        window.render_frame(cx);
        // Rows are centered at most CONTENT_WIDTH wide, inside px_4.
        let width = f32::from(window.viewport_size().width);
        let left = 16. + ((width - 32. - design::CONTENT_WIDTH) / 2.).max(0.);
        (0..300)
            .step_by(4)
            .map(|y| {
                TextSelection::clear(window, cx);
                let y = px(y as f32);
                drag(
                    window,
                    cx,
                    point(px(left + 20.), y),
                    point(px(left + 400.), y),
                );
                TextSelection::selected_text(window, cx)
            })
            .collect::<Vec<_>>()
    });
    // Each drag starts just inside its line, so match the words after.
    for wanted in ["notice worth copying", "ls", "reason worth copying"] {
        assert!(
            selections.iter().any(|s| s.contains(wanted)),
            "no drag selected {wanted:?}: {selections:?}"
        );
    }
    // Always allow, even with nothing the harness suggests; no MCP server
    // to trust.
    cx.update(|window, _| {
        assert!(window.try_find(("always", 1usize)).is_some());
        assert!(window.try_find(("trust", 1usize)).is_none());
    });
}

#[gpui_kit::test]
fn copied_selection_has_markdown_and_html(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    cx.update(gpui_kit::init);
    let project = ProjectRecord::new("Test".into(), "/tmp".into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.items.push(ChatItem::User {
        text: "x * y\nz".into(),
        presentation: None,
        attachments: Vec::new(),
    });
    record.items.push(ChatItem::Assistant {
        text: "Some **bold** text.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\nThe end.".into(),
        presentation: None,
    });
    let session = cx.update(|cx| cx.new(|cx| Session::new(record, cx)));
    let window = cx.add_window({
        let session = session.clone();
        |window, cx| {
            let view = cx.new(|_| TranscriptFixture { session });
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let cx = &mut VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    let (plain, html) = cx.update(|window, cx| {
        window.render_frame(cx);
        let width = f32::from(window.viewport_size().width);
        let left = 16. + ((width - 32. - design::CONTENT_WIDTH) / 2.).max(0.);
        // From the end of the reply's last line back up past the user's message.
        drag(
            window,
            cx,
            point(px(left + 60.), px(240.)),
            point(px(left), px(0.)),
        );
        let verbatim = session.read(cx).verbatim_text_views();
        crate::rich_copy::selection_flavors(&verbatim, window, cx).expect("a selection")
    });
    for wanted in [
        "x * y\nz",
        "**bold**",
        "| a | b |\n|---|---|\n| 1 | 2 |",
        "The end",
    ] {
        assert!(plain.contains(wanted), "{wanted:?} not in {plain:?}");
    }
    for wanted in [
        // Literal, with its line break, and a paragraph of its own.
        "<p>x * y<br />\nz</p>",
        "<strong>bold</strong>",
        "<table",
        ">1</td>",
        "The end",
    ] {
        assert!(html.contains(wanted), "{wanted:?} not in {html:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/plan-ui-test"]
fn plan_ui_preview() {
    use crate::session::SessionEvent;
    use gpui_kit::{
        HeadlessAppContext,
        component::{Theme, ThemeMode},
        test::TestWindowExt as _,
    };
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    let output = std::env::current_dir()
        .unwrap()
        .join("../../target/plan-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().into());
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        for approved in [false, true] {
            let mut cx = HeadlessAppContext::with_platform(
                Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
                Arc::new(crate::assets::Assets),
                gpui_kit::platform::current_headless_renderer,
            );
            cx.update(|cx| {
                gpui_kit::init(cx);
                design::init(cx);
                Theme::change(mode, None, cx);
            });
            let mut session = None;
            let handle = cx.open_window(size(px(760.), px(560.)), |window, cx| {
                let project = ProjectRecord::new("Test".into(), temp.path().into());
                let mut record = SessionRecord::new(&project, AgentSetup::default());
                record.ticket = Some(if approved { crate::session::TicketPhase::Implementing } else { crate::session::TicketPhase::Planning });
                record.final_plan = Some("# Improve project search\n\n- Add keyboard navigation.\n- Keep the current selection visible.\n- Verify both appearances.".into());
                record.items.push(ChatItem::Plan {
                    request_id: "preview".into(),
                    input: serde_json::json!({"plan":format!("<proposed_plan>\n<girard_plan>\n{}\n</girard_plan>\n</proposed_plan>", record.final_plan.as_ref().unwrap())}),
                    decision: if approved { Decision::Allowed } else { Decision::Pending },
                });
                if approved {
                    record.approved_plan_item = Some(0);
                    record.items.push(ChatItem::ImplementationRequest { text: format!("{}{}", crate::kanban::IMPLEMENT_PREFIX, record.final_plan.as_ref().unwrap()) });
                }
                let view = cx.new(|cx| Session::new(record, cx));
                session = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            }).unwrap();
            let session = session.unwrap();
            let requests = Arc::new(AtomicUsize::new(0));
            let received = requests.clone();
            let _sub = cx.update(|cx| {
                cx.subscribe(&session, move |_, event, _| {
                    if matches!(event, SessionEvent::ApprovePlan { item: 0 }) {
                        received.fetch_add(1, Ordering::SeqCst);
                    }
                })
            });
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(250));
            cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                .unwrap();
            cx.capture_screenshot(handle.into())
                .unwrap()
                .save(output.join(format!("plan-{appearance}-{approved}.png")))
                .unwrap();
            cx.update_window(handle.into(), |_, window, cx| {
                if approved {
                    assert!(window.try_find(("approve-ticket-plan", 0usize)).is_none());
                }
                // A transcript-only fixture starts without the workspace composer focus.
                window.focus_next(cx);
                window.render_frame(cx);
                window.press("tab", cx);
                window.press("shift-tab", cx);
                window.press("enter", cx);
            })
            .unwrap();
            cx.run_until_parked();
            if approved {
                cx.update(|cx| assert!(session.read(cx).expanded.contains(&1)));
                cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle.into())
                    .unwrap()
                    .save(output.join(format!("message-expanded-{appearance}.png")))
                    .unwrap();
                cx.update_window(handle.into(), |_, window, cx| {
                    let sid = session.read(cx).id().to_string();
                    window.click(
                        SharedString::from(format!("implementation-copy-{sid}-1")),
                        cx,
                    );
                    let expected = match &session.read(cx).record.items[1] {
                        ChatItem::ImplementationRequest { text } => text.clone(),
                        _ => unreachable!(),
                    };
                    assert_eq!(
                        cx.read_from_clipboard().unwrap().text().as_deref(),
                        Some(expected.as_str())
                    );
                    window.click(("implementation-request", 1usize), cx);
                })
                .unwrap();
                cx.update(|cx| assert!(!session.read(cx).expanded.contains(&1)));
            } else {
                assert_eq!(requests.load(Ordering::SeqCst), 1);
                cx.update_window(handle.into(), |_, window, cx| {
                    window.click(("approve-ticket-plan", 0usize), cx);
                })
                .unwrap();
                cx.run_until_parked();
                assert_eq!(requests.load(Ordering::SeqCst), 2);
            }
        }
    }
}

#[gpui_kit::test]
fn typing_reuses_transcript_but_session_and_viewport_changes_refresh_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for cached in [false, true] {
        let (handle, fixture) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |window, cx| {
                    cx.new(|cx| {
                        let project = ProjectRecord::new("Test".into(), "/tmp".into());
                        let mut record = SessionRecord::new(&project, AgentSetup::default());
                        record.items.push(ChatItem::Assistant {
                            presentation: None,
                            text: "# Conversation\n\nA response with **markdown**.".repeat(50),
                        });
                        TypingFixture {
                            session: cx.new(|cx| Session::new(record, cx)),
                            composer: cx.new(|cx| TextareaState::new(window, cx).rows(2)),
                            cached,
                        }
                    })
                },
            )
            .unwrap()
        });
        let (session, composer) = cx.update(|cx| {
            let f = fixture.read(cx);
            (f.session.clone(), f.composer.clone())
        });
        TRACKED.set(Some(session.entity_id()));
        cx.update_window(handle, |_, window, cx| {
            composer.update(cx, |c, cx| c.focus(window, cx));
            window.draw(cx).clear(cx);
        })
        .unwrap();
        cx.run_until_parked();
        let before = RENDERS.get();
        for _ in 0..20 {
            cx.update_window(handle, |_, window, cx| {
                composer.update(cx, |c, cx| c.insert("a", window, cx));
                // Match the workspace's completion-change notification.
                fixture.update(cx, |_, cx| cx.notify());
                window.draw(cx).clear(cx);
            })
            .unwrap();
            cx.run_until_parked();
        }
        let renders = RENDERS.get() - before;
        eprintln!("cached={cached}: {renders} transcript renders for 20 input events");
        assert_eq!(
            cx.update(|cx| composer.read(cx).value().to_string()),
            "a".repeat(20)
        );
        if !cached {
            assert!(renders >= 20);
            continue;
        }
        assert_eq!(renders, 0, "typing must reuse the transcript");

        let before = RENDERS.get();
        session.update(cx, |s, cx| s.toggle_expanded(0, cx));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        assert!(RENDERS.get() > before, "session changes must redraw");

        let before = RENDERS.get();
        let scroller = cx.update(|cx| session.read(cx).scroller.clone());
        scroller.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        assert!(RENDERS.get() > before, "scroller changes must redraw");

        let before = RENDERS.get();
        cx.simulate_window_resize(handle, size(px(650.), px(500.)));
        cx.update_window(handle, |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        assert!(RENDERS.get() > before, "viewport changes must redraw");
    }
}

/// A tool's picture opens the image viewer over the whole conversation's
/// images, which the arrow keys step through.
#[gpui_kit::test]
fn clicking_a_tool_image_opens_the_conversation_gallery(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let dir = tempfile::tempdir().unwrap();
    let picture = |name: &str| {
        let path = dir.path().join(name);
        image::RgbImage::new(1200, 800).save(&path).unwrap();
        SavedImage {
            path,
            width: 1200,
            height: 800,
        }
    };
    let project = ProjectRecord::new("Test".into(), dir.path().to_path_buf());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    record.cwd = dir.path().to_path_buf();
    record.items.push(ChatItem::User {
        text: "Look".into(),
        presentation: None,
        attachments: vec![
            SavedAttachment::File {
                path: dir.path().join("notes.txt"),
            },
            SavedAttachment::Image(picture("pasted.png")),
        ],
    });
    record.items.push(ChatItem::Tool {
        id: "t1".into(),
        name: "screenshot".into(),
        input: serde_json::json!({}),
        result: Some("ok".into()),
        images: vec![picture("first.png"), picture("second.png")],
        is_error: false,
        nested: false,
    });
    record.items.push(ChatItem::Assistant {
        text: "Here:\n\n![chart](chart.png)\n\n```mermaid\nflowchart TD\n  A --> B\n```\n".into(),
        presentation: None,
    });
    let mut session = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Session::new(record, cx));
        session = Some(view.clone());
        let fixture = cx.new(|_| TranscriptFixture { session: view });
        gpui_kit::base::Root::new(fixture, window, cx)
    });
    let session = session.unwrap();
    cx.simulate_resize(size(px(1000.), px(900.)));
    cx.update(|window, cx| {
        let keys: Vec<_> = gallery::gallery(session.read(cx), cx)
            .into_iter()
            .map(|image| image.key)
            .collect();
        let chart = dir.path().join("chart.png").display().to_string();
        assert_eq!(
            keys,
            [
                ImageKey::Item { row: 0, n: 1 },
                ImageKey::Item { row: 1, n: 0 },
                ImageKey::Item { row: 1, n: 1 },
                ImageKey::Markdown(chart.into()),
                ImageKey::Mermaid("flowchart TD\n  A --> B".into()),
            ]
        );

        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        let sid = session.read(cx).record.id.clone();
        window.click(SharedString::from(format!("tool-image-{sid}-1-1")), cx);
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
        // The third of five, so both ways are open.
        assert!(window.try_find("image-previous").is_some());
        assert!(window.try_find("image-next").is_some());
        // A 1200px picture is shrunk to fit; "1" shows it at its own size.
        assert_ne!(window.find("image-zoom-level").label(), Some("100%"));
        window.press("1", cx);
        window.render_frame(cx);
        assert_eq!(window.find("image-zoom-level").label(), Some("100%"));
        // The Markdown image's file is missing, so its size is unknown and
        // it can only be fitted.
        window.press("right", cx);
        window.render_frame(cx);
        assert_eq!(window.find("image-zoom-level").label(), Some("Fit"));
        // The Mermaid diagram is drawn as a vector, enlarged to fit.
        window.press("right", cx);
        window.render_frame(cx);
        let zoom = window.find("image-zoom-level").label().unwrap().to_string();
        let percent: f32 = zoom.trim_end_matches('%').parse().unwrap();
        assert!(percent > 100., "{zoom}");
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
    });
}

/// The jump-to-latest button shows only while the reader is scrolled up, and
/// takes them back to the newest message, following it again.
#[gpui_kit::test]
fn jump_button_shows_while_scrolled_up_and_returns_to_the_latest(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    use std::time::Duration;
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::design::init(cx);
    });
    let project = ProjectRecord::new("Test".into(), "/tmp".into());
    let mut record = SessionRecord::new(&project, AgentSetup::default());
    for n in 0..30 {
        record.items.push(ChatItem::Assistant {
            presentation: None,
            text: format!("Response {n}.\n\n{}", "A long line of text. ".repeat(40)),
        });
    }
    let mut session = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Session::new(record, cx));
        session = Some(view.clone());
        let fixture = cx.new(|_| TranscriptFixture { session: view });
        gpui_kit::base::Root::new(fixture, window, cx)
    });
    let session = session.unwrap();
    cx.simulate_resize(size(px(800.), px(600.)));
    let scroller = cx.update(|_, cx| session.read(cx).scroller.clone());
    let jump = cx.update(|_, cx| {
        let root = ElementId::from(SharedString::from(format!(
            "scroller-{}",
            session.read(cx).record.id
        )));
        ElementId::from((root, "jump-to-latest"))
    });
    let settle = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(250));
        cx.update(|window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        });
    };

    settle(cx);
    cx.update(|window, _| assert!(window.try_find(jump.clone()).is_none()));

    scroller.update(cx, |s, cx| {
        s.scroll_to_item(0, cx);
    });
    settle(cx);
    cx.update(|window, cx| {
        assert!(scroller.read(cx).is_scrolled_up());
        let button = window.find(jump.clone());
        assert_ne!(button.disabled(), Some(true));
        window.click(jump.clone(), cx);
    });
    cx.run_until_parked();
    cx.update(|_, cx| assert!(scroller.read(cx).is_following_tail()));
    settle(cx);
    cx.update(|window, _| assert!(window.try_find(jump.clone()).is_none()));
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/jump-button-ui-test"]
fn jump_button_preview() {
    use gpui_kit::{
        HeadlessAppContext,
        component::{Theme, ThemeMode},
        test::TestWindowExt as _,
    };
    use std::{sync::Arc, time::Duration};

    let output = std::env::current_dir()
        .unwrap()
        .join("../../target/jump-button-ui-test");
    std::fs::create_dir_all(&output).unwrap();
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(crate::assets::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut session = None;
        let handle = cx
            .open_window(size(px(760.), px(560.)), |window, cx| {
                let project = ProjectRecord::new("Test".into(), "/tmp".into());
                let mut record = SessionRecord::new(&project, AgentSetup::default());
                for n in 0..20 {
                    record.items.push(ChatItem::Assistant {
                        presentation: None,
                        text: format!(
                            "## Step {n}\n\n{}",
                            "The agent explains what it changed and why. ".repeat(12)
                        ),
                    });
                }
                let view = cx.new(|cx| Session::new(record, cx));
                session = Some(view.clone());
                let fixture = cx.new(|_| TranscriptFixture { session: view });
                cx.new(|cx| gpui_kit::base::Root::new(fixture, window, cx))
            })
            .unwrap();
        let session = session.unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        let scroller = cx.update(|cx| session.read(cx).scroller.clone());
        // Partway up, so text sits behind the button.
        cx.update(|cx| scroller.update(cx, |s, cx| s.scroll_to_item(10, cx)));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
        cx.advance_clock(Duration::from_millis(250));
        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.capture_screenshot(handle.into())
            .unwrap()
            .save(output.join(format!("jump-button-{appearance}.png")))
            .unwrap();
    }
}

#[::core::prelude::v1::test]
fn elapsed_time_reads_at_a_glance() {
    use std::time::Duration;
    let f = |secs| crate::text::format_elapsed(Duration::from_secs(secs));
    assert_eq!(f(0), "0s");
    assert_eq!(f(59), "59s");
    assert_eq!(f(61), "1m 01s");
    assert_eq!(f(3725), "1h 02m");
    assert_eq!(f(86399), "23h 59m");
    assert_eq!(f(2 * 86400 + 3 * 3600 + 59), "2d 03h");
}
