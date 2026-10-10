use super::*;
use crate::store::{ProjectRecord, SessionDefaults, SessionRecord};
use gpui_kit::component::input::{Textarea, TextareaState};
use std::{cell::Cell, prelude::v1::test};

thread_local! {
    pub(super) static RENDERS: Cell<usize> = const { Cell::new(0) };
    pub(super) static TRACKED: Cell<Option<EntityId>> = const { Cell::new(None) };
}

#[test]
fn merge_details_preserve_full_content_and_hide_only_terminal_marker() {
    let text = format!("{}\n<wisp_merge_ready/> \n", "Long response ".repeat(1000));
    assert_eq!(
        merge_message_body(&text, ChatPresentation::MergeInstructions),
        text
    );
    assert_eq!(
        merge_message_body(&text, ChatPresentation::MergeReady),
        "Long response ".repeat(1000).trim_end()
    );
    assert_eq!(
        merge_message_body("<wisp_merge_ready/>", ChatPresentation::MergeReady),
        ""
    );
    let quoted = "Mention <wisp_merge_ready/> in your explanation.";
    assert_eq!(
        merge_message_body(quoted, ChatPresentation::MergeReady),
        quoted
    );
}

#[gpui_kit::test]
fn merge_disclosure_supports_keyboard_and_read_only_history(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let project = ProjectRecord::new("Test".into(), "/tmp".into());
    let mut record = SessionRecord::new(&project, SessionDefaults::default());
    record.ticket_stage = Some(crate::kanban::Stage::Done);
    record.items.push(ChatItem::Assistant {
        text: "Ready. <wisp_merge_ready/>".into(),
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
    let mut record = SessionRecord::new(&project, SessionDefaults::default());
    record.items.push(ChatItem::Notice {
        kind: NoticeKind::Info,
        text: "A notice worth copying".into(),
    });
    record.items.push(ChatItem::Permission {
        request_id: "1".into(),
        tool_name: "Bash".into(),
        input: serde_json::json!({ "command": "ls" }),
        reason: Some("A reason worth copying".into()),
        suggestions: Value::Null,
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
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Vulkan; writes isolated screenshots under target/plan-ui-test"]
fn plan_ui_preview() {
    use crate::{kanban::Stage, session::SessionEvent};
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
                let mut record = SessionRecord::new(&project, SessionDefaults::default());
                record.ticket_stage = Some(if approved { Stage::InProgress } else { Stage::Planning });
                record.final_plan = Some("# Improve project search\n\n- Add keyboard navigation.\n- Keep the current selection visible.\n- Verify both appearances.".into());
                record.items.push(ChatItem::Plan {
                    request_id: "preview".into(),
                    input: serde_json::json!({"plan":format!("<proposed_plan>\n<wisp_plan>\n{}\n</wisp_plan>\n</proposed_plan>", record.final_plan.as_ref().unwrap())}),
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
                        let mut record = SessionRecord::new(&project, SessionDefaults::default());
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
