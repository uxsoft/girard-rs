//! The built-in browser and the tools agents drive it with.

use super::*;

/// A headless app with the browser engine started as the app starts it, or
/// `None` when the girard binary its subprocesses run from isn't built.
fn browser_test_app() -> Option<HeadlessAppContext> {
    let Some(girard) = crate::canvas::browser::test_subprocess_binary() else {
        eprintln!("build the girard binary first: cargo build -p girard");
        return None;
    };
    let mut cx = drawing_cx();
    cx.update(|cx| {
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
            cx.redraw(window);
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
    let output = preview_output("browser-test");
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
    let window = Some(handle.into());

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("canvas-empty-Browser", cx);
    })
    .unwrap();
    settle(&mut cx, window, 5);
    let tabs = cx.update(|cx| workspace.read(cx).settings.ui.canvas_tabs[&project.id].clone());
    assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Browser);

    let browser = cx.update(|cx| {
        workspace
            .read(cx)
            .canvas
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
        workspace.read(cx).settings.ui.canvas_tabs[&project.id]
            .active_tab()
            .unwrap()
            .url
            .clone()
    });
    assert!(url.unwrap().starts_with("data:text/html"));
    for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
        cx.update(|cx| Theme::change(mode, None, cx));
        settle(&mut cx, window, 10);
        cx.save_shot(handle, output.join(format!("browser-{appearance}.png")));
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
    cx.save_shot(handle, output.join("browser-menu.png"));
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
    cx.save_shot(handle, output.join("browser-devtools.png"));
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
/// navigating and in the popups they open. Every page, the user's and
/// agents', is Google Chrome to sites, in its client hints too, from its
/// first request on, and the user's popups keep their referrer. Needs a display (`xvfb-run -a`) and the girard binary
/// built.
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
    // Each page puts what its first script saw into its title, and the
    // brands it saw into `firstBrands`. They come
    // from a server, which keeps the headers each page's request sent:
    // pages can't open data: URLs at the top level.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    type Sent = std::collections::HashMap<String, std::collections::HashMap<String, String>>;
    let sent = std::sync::Arc::new(std::sync::Mutex::new(Sent::new()));
    let server_sent = sent.clone();
    std::thread::spawn(move || {
        for mut stream in server.incoming().map_while(Result::ok) {
            let sent = server_sent.clone();
            // Chromium opens connections ahead of requests: one thread each.
            std::thread::spawn(move || {
                use std::io::{BufRead as _, Write as _};
                let mut reader = std::io::BufReader::new(&stream);
                let mut request = String::new();
                if reader.read_line(&mut request).unwrap_or(0) == 0 {
                    return;
                }
                let name = request.split(' ').nth(1).unwrap_or("/");
                let name = name.trim_start_matches('/').to_string();
                let mut headers = std::collections::HashMap::new();
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    if let Some((header, value)) = line.split_once(':') {
                        headers.insert(header.to_ascii_lowercase(), value.trim().to_string());
                    }
                    line.clear();
                }
                sent.lock().unwrap().insert(name.clone(), headers);
                let body = format!(
                    "<title>{name}</title><script>document.title += ' ' + navigator.webdriver; \
                     window.firstBrands = navigator.userAgentData.brands.map(b => b.brand).join()</script>"
                );
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .ok();
            });
        }
    });
    let header = |name: &str, header: &str| {
        sent.lock()
            .unwrap()
            .get(name)
            .and_then(|headers| headers.get(header).cloned())
    };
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
        let brands_sent = header(name, "sec-ch-ua");
        assert!(
            brands_sent
                .as_deref()
                .is_some_and(|b| b.contains("\"Google Chrome\"")),
            "{name} sent sec-ch-ua {brands_sent:?}"
        );
        let brands = evaluate(cx, None, page, "window.firstBrands");
        assert!(
            brands.as_str().is_some_and(|b| b.contains("Google Chrome")),
            "{name} has brands {brands}"
        );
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
    let popups_seen = popups;
    let popups = popups_seen.borrow().clone();
    for (owner, popup) in popups {
        let name = if owner.is_some() {
            "agent-popup"
        } else {
            "user-popup"
        };
        check(&mut cx, &popup, name);
    }
    // Held for its client hints, a person's popup still comes from its
    // opener, which sign-in providers check.
    assert_eq!(header("user-popup", "referer"), Some(url("user")));
    assert_eq!(header("agent-popup", "referer"), Some(url("agent-next")));
    // Another site's popup too (localhost is another site than 127.0.0.1),
    // which gets the opener's origin only.
    let expression = format!("window.open('http://localhost:{port}/user-site-popup') !== null");
    let open = cx.update(|cx| {
        user.read(cx).devtools_call(
            "Runtime.evaluate",
            json!({ "expression": expression, "userGesture": true, "returnByValue": true }),
            cx,
        )
    });
    cx.update(|cx| cx.background_spawn(open).detach());
    let opened = poll_until(&mut cx, None, 300, |_| popups_seen.borrow().len() == 3);
    assert!(opened, "the other site's popup opened");
    let site_popup = popups_seen.borrow()[2].1.clone();
    check(&mut cx, &site_popup, "user-site-popup");
    assert_eq!(
        header("user-site-popup", "referer"),
        Some(format!("http://127.0.0.1:{port}/"))
    );
    cx.update(|cx| hub::hub(cx).update(cx, |hub, _| hub.shutdown(Duration::from_secs(3))));
}

/// A user's browser tab against a Cloudflare challenge: prints what the page
/// sees of the browser, then opens the challenge and clicks its checkbox the
/// way a person would. Needs Vulkan, a display (`xvfb-run -a`), the network
/// and the girard binary built. Screenshots go to target/cloudflare-probe.
/// `GIRARD_PROBE_URL` picks the challenge, `GIRARD_PROBE_CLICK=x,y` where to
/// click in the page (find it in before.png; without it the probe stops
/// there), `GIRARD_PROBE_SCRIPT` a fingerprint script of your own and
/// `GIRARD_PROBE_AFTER` a script to run on the challenge's page once it
/// has loaded (a site's own API calls, say).
#[test]
#[ignore = "requires Vulkan, a display, the network and a built girard binary"]
fn cloudflare_probe() {
    use crate::{canvas::CanvasTool, session::Session, store};
    use gpui_kit::Modifiers;
    let output = preview_output("cloudflare-probe");
    let challenge = std::env::var("GIRARD_PROBE_URL")
        .unwrap_or_else(|_| "https://nopecha.com/demo/cloudflare".into());
    let script = std::env::var("GIRARD_PROBE_SCRIPT")
        .map(|path| std::fs::read_to_string(path).unwrap())
        .unwrap_or_else(|_| {
            "({ webdriver: navigator.webdriver, ua: navigator.userAgent, \
             brands: navigator.userAgentData.brands, \
             screen: [screen.width, screen.height], \
             available: [screen.availWidth, screen.availHeight], \
             inner: [innerWidth, innerHeight], outer: [outerWidth, outerHeight], \
             position: [screenX, screenY], dpr: devicePixelRatio })"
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
        w.settings.ui.canvas_width = Some(760.);
        cx.notify();
    });
    let window = Some(handle.into());
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("canvas-empty-Browser", cx);
    })
    .unwrap();
    settle(&mut cx, window, 5);
    let tabs = cx.update(|cx| workspace.read(cx).settings.ui.canvas_tabs[&project.id].clone());
    assert_eq!(tabs.active_tab().unwrap().tool, CanvasTool::Browser);
    let browser = cx.update(|cx| {
        workspace
            .read(cx)
            .canvas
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
        cx.save_shot(handle, output.join(name));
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
    if let Ok(after) = std::env::var("GIRARD_PROBE_AFTER") {
        let seen = evaluate(&mut cx, window, &page, &after);
        eprintln!("after: {seen}");
    }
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
    let mut session_id = String::new();
    let (handle, workspace, ()) = cx.open_workspace_with((1240., 820.), |w, _window, cx| {
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.role = crate::store::SessionRole::Orchestrator;
        record.title = "Orchestrator".into();
        session_id = record.id.clone();
        let session = cx.new(|cx| Session::new(record, cx));
        w.sessions.push(session.clone());
        w.active = Some(session);
        w.settings.ui.active_board = None;
        w.settings.ui.canvas_tabs.clear();
        w.settings.ui.canvas_open = true;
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
    let tabs = cx.update(|cx| workspace.read(cx).settings.ui.canvas_tabs[&project.id].clone());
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
    let mut cx = drawing_cx();
    cx.update(|cx| {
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
    let mut user_page = None;
    let mut session_id = String::new();
    let (handle, workspace, ()) = cx.open_workspace_with((1240., 820.), |w, _window, cx| {
        let mut record = store::SessionRecord::new(&project, store::AgentSetup::default());
        record.role = crate::store::SessionRole::Orchestrator;
        record.title = "Orchestrator".into();
        session_id = record.id.clone();
        let session = cx.new(|cx| Session::new(record, cx));
        w.sessions.push(session.clone());
        w.active = Some(session);
        w.settings.ui.active_board = None;
        w.settings.ui.canvas_tabs.clear();
        w.settings.ui.canvas_open = true;
        let url = format!("{site}/opener");
        let page = w.open_page(&project.id, &url, Owner::User, cx);
        w.add_browser_tab(project.id.clone(), page.clone(), url, None, cx);
        user_page = Some(page);
        cx.notify();
    });
    let user_page = user_page.unwrap();
    // The browser runs on real threads: give it wall-clock time.
    let pump = |cx: &mut HeadlessAppContext| {
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
        cx.redraw(handle);
        cx.advance_clock(Duration::from_millis(50));
    };
    let user_tabs = |cx: &mut HeadlessAppContext| {
        cx.update(|cx| {
            workspace.read(cx).settings.ui.canvas_tabs[&project.id]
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
            w.canvas
                .browsers
                .values()
                .any(|tab| tab.view.read(cx).page().entity_id() == page)
                || w.canvas
                    .browser_targets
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
                    .canvas
                    .browsers
                    .iter()
                    .find(|(_, tab)| tab.view.read(cx).page().entity_id() == id)
                    .map(|(tab, _)| tab.clone())
                    .or_else(|| {
                        w.canvas
                            .browser_targets
                            .iter()
                            .find(|(_, (_, page))| page.entity_id() == id)
                            .map(|(tab, _)| tab.clone())
                    })
                    .expect("the user's page has a tab");
                w.settings
                    .ui
                    .canvas_tabs
                    .get_mut(&project.id)
                    .unwrap()
                    .active = Some(tab);
                cx.notify();
            })
        });
        let view = |cx: &mut HeadlessAppContext| {
            cx.update(|cx| {
                workspace
                    .read(cx)
                    .canvas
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
