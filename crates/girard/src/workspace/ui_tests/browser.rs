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

/// The browser tools, through Girard's MCP server, on the embedded browser:
/// an agent sees and drives only its own pages, and the pages it opens become
/// canvas tabs. Needs Vulkan and the girard binary built.
#[test]
#[ignore = "requires Vulkan and a built girard binary"]
fn browser_agent_tools() {
    use crate::canvas::browser::Owner;
    use crate::{canvas::CanvasTool, session::Session, store};

    let site = tools_site();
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
    let agent = AgentTools::new(&workspace, &session_id, &mut cx);

    // The agent's side runs on a thread while the app runs here.
    let (done_tx, done) = std::sync::mpsc::channel::<Result<(), String>>();
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            exercise_browser_tools(&agent, &site);
        }));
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
    // The agent opened two pages and closed one; no blank one is left over.
    assert_eq!(agent_tabs, 1, "{tabs:?}");
}

/// Sign-in popups, the way OAuth logins (Backstage, for one) open them: a
/// `window.open` popup that posts a message to its opener and closes. The
/// user's popups work with or without an agent's browser tools connected,
/// and an agent sees and drives the popups of its own pages. Needs Vulkan
/// and the girard binary built.
#[test]
#[ignore = "requires Vulkan and a built girard binary"]
fn browser_popups() {
    use crate::canvas::browser::{Owner, hub::HubEvent};
    use crate::{canvas::CanvasTool, session::Session, store};
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc};

    let target_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let girard = target_dir.join("debug/girard");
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

    let agent = AgentTools::new(&workspace, &session_id, &mut cx);
    // The agent's side runs on a thread while the app runs here: it connects,
    // waits while the user logs in, then logs in on a page of its own.
    let (connected_tx, connected) = std::sync::mpsc::channel::<()>();
    let (go_tx, go) = std::sync::mpsc::channel::<()>();
    let (done_tx, done) = std::sync::mpsc::channel::<Result<(), String>>();
    let opener = format!("{site}/opener?stay");
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            // Connected, and attached to a page of its own.
            agent.tool("browser_open", json!({ "url": "about:blank" }));
            connected_tx.send(()).unwrap();
            go.recv().unwrap();
            agent.tool("browser_open", json!({ "url": opener }));
            let pages = agent.tool("browser_pages", json!({}));
            let page = page_id(&pages, "Opener");
            let snapshot = agent.tool("browser_snapshot", json!({ "page": page }));
            let login = element_ref(&snapshot, "button \"Log in\"");
            agent.tool("browser_click", json!({ "ref": login }));
            let mut pages = String::new();
            for _ in 0..40 {
                pages = agent.tool("browser_pages", json!({}));
                if pages.contains("Popup") {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            assert!(pages.contains("Popup"), "the agent sees its popup: {pages}");
            let title = agent.tool(
                "browser_evaluate",
                json!({ "function": "() => document.title", "page": page }),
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
    const OPENER: &str = "<title>Opener</title><style>body{margin:0}</style>\
<script>addEventListener('message', e => document.title = 'got ' + e.data)</script>\
<button id=login style='display:block;width:200px;height:60px' \
onclick=\"window.open('/popup' + location.search, 'login', 'popup,width=480,height=600')\">Log in</button>";
    const POPUP: &str = "<title>Popup</title>\
<script>opener.postMessage('signed-in', '*');\
if (!location.search.includes('stay')) setTimeout(() => window.close(), 500)</script>";
    serve(|path, _| {
        let body = if path.starts_with("/popup") {
            POPUP
        } else {
            OPENER
        };
        body.into()
    })
}

/// Serves the HTML `answer` gives for a path and the port on localhost;
/// returns the site's URL.
fn serve(answer: impl Fn(&str, u16) -> String + Send + Sync + 'static) -> String {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let answer = std::sync::Arc::new(answer);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let answer = answer.clone();
            // Chromium opens connections ahead of requests: one thread each.
            std::thread::spawn(move || {
                let mut request = [0; 4096];
                let n = stream.read(&mut request).unwrap_or(0);
                let request = String::from_utf8_lossy(&request[..n]);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                let body = answer(path, port);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .ok();
            });
        }
    });
    format!("http://127.0.0.1:{port}")
}

/// A page with what the browser tools are for: fields, a dialog, a drag, a
/// request, console output, and frames of its own site and of another.
fn tools_site() -> String {
    const PAGE: &str = r#"<title>Agent page</title><style>body{margin:0;padding:8px;min-height:3000px;border-right:8px solid lime;background:linear-gradient(red,blue)}
@media (prefers-color-scheme: dark) { body { --scheme: dark } }</style>
<button onclick="document.title='clicked'">Press</button>
<button ondblclick="document.title='double'">Twice</button>
<button onclick="document.title='answer '+confirm('Sure?')">Ask</button>
<button onmouseover="document.title='hovered'">Hover</button>
<button onclick="setTimeout(() => document.body.append('Arrived'), 700)">Later</button>
<button disabled>Off</button>
<input aria-label="Name" value="old" onkeydown="if (event.key==='Enter') document.title='entered '+this.value">
<select aria-label="Color"><option value="r">Red</option><option value="g">Green</option></select>
<input type="checkbox" aria-label="Agree">
<input type="date" aria-label="Day">
<div id="from" draggable="true" role="button" aria-label="Parcel" style="width:80px;height:40px"
 ondragstart="event.dataTransfer.setData('text/plain','parcel')">Parcel</div>
<div id="to" role="button" aria-label="Shelf" style="width:80px;height:40px" ondragover="event.preventDefault()"
 ondrop="event.preventDefault();document.title='dropped '+event.dataTransfer.getData('text/plain')">Shelf</div>
<iframe src="/near" width="300" height="80"></iframe>
<iframe src="http://localhost:PORT/far" width="300" height="80"></iframe>
<div style="height:1500px"></div><button onclick="document.title='bottom'">Bottom</button>
<script>console.log('hello', {a: 1}); console.error('went wrong'); fetch('/data?x=1')</script>"#;
    const FRAME: &str = r#"<button onclick="this.textContent='pressed'">WHERE button</button>
<input aria-label="WHERE field">"#;
    serve(|path, port| match path {
        "/near" => FRAME.replace("WHERE", "Near"),
        "/far" => FRAME.replace("WHERE", "Far"),
        "/alerts" => "<title>Alerts</title>\
<script>onload = () => setTimeout(() => alert('Welcome'), 0)</script>"
            .into(),
        "/next" => "<title>Next page</title><p>Second</p>".into(),
        path if path.starts_with("/data") => "some data".into(),
        _ => PAGE.replace("PORT", &port.to_string()),
    })
}

/// Goes through every browser tool as an agent would.
fn exercise_browser_tools(agent: &AgentTools, site: &str) {
    use serde_json::json;
    let none = agent.tool("browser_pages", json!({}));
    assert!(none.contains("no page open"), "{none}");
    let error = agent.error("browser_snapshot", json!({}));
    assert!(error.contains("browser_open"), "{error}");

    // A URL that can't be opened leaves no tab.
    agent.error("browser_open", json!({ "url": "no url" }));
    let none = agent.tool("browser_pages", json!({}));
    assert!(none.contains("no page open"), "{none}");

    // At the same time, each gets a page of its own.
    std::thread::scope(|scope| {
        for path in ["", "/next"] {
            let url = format!("{site}{path}");
            scope.spawn(move || agent.tool("browser_open", json!({ "url": url })));
        }
    });
    let pages = agent.tool("browser_pages", json!({}));
    assert_eq!(pages.lines().count(), 2, "{pages}");
    let (first, other) = (page_id(&pages, "Agent page"), page_id(&pages, "Next page"));
    agent.tool("browser_close", json!({ "page": other }));

    // A page that alerts once loaded says so.
    let alerts = agent.tool("browser_open", json!({ "url": format!("{site}/alerts") }));
    assert!(alerts.contains("Welcome"), "{alerts}");
    agent.tool("browser_dialog", json!({ "accept": true }));
    // Its blank popup is left alone.
    agent.tool(
        "browser_evaluate",
        json!({ "function": "() => { window.open('') }" }),
    );
    let mut pages = String::new();
    for _ in 0..40 {
        pages = agent.tool("browser_pages", json!({}));
        if pages.contains("about:blank") {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(pages.contains("about:blank"), "{pages}");
    agent.tool("browser_open", json!({ "url": format!("{site}/next") }));
    let pages = agent.tool("browser_pages", json!({}));
    assert_eq!(pages.lines().count(), 4, "{pages}");
    assert!(pages.contains("about:blank"), "{pages}");
    for line in pages.lines() {
        let id: u64 = line.split(':').next().unwrap().parse().unwrap();
        if id != first {
            agent.tool("browser_close", json!({ "page": id }));
        }
    }
    let pages = agent.tool("browser_pages", json!({}));
    assert_eq!(pages.lines().count(), 1, "{pages}");
    assert!(!pages.contains("User page"), "{pages}");

    let title = |want: &str| {
        let title = agent.tool(
            "browser_evaluate",
            json!({ "function": "() => document.title" }),
        );
        assert_eq!(title, format!("\"{want}\""));
    };
    let snapshot = agent.tool("browser_snapshot", json!({}));
    assert!(snapshot.contains("button \"Off\"") && snapshot.contains("disabled"));
    let at = |what: &str| element_ref(&snapshot, what);
    agent.tool("browser_click", json!({ "ref": at("button \"Press\"") }));
    title("clicked");
    agent.tool(
        "browser_click",
        json!({ "ref": at("button \"Twice\""), "double": true }),
    );
    title("double");
    agent.tool("browser_hover", json!({ "ref": at("button \"Hover\"") }));
    title("hovered");
    agent.tool("browser_click", json!({ "ref": at("button \"Bottom\"") }));
    title("bottom");

    let name = at("textbox \"Name\"");
    agent.tool("browser_fill", json!({ "ref": name, "value": "Ada é" }));
    agent.tool("browser_press_key", json!({ "ref": name, "keys": "enter" }));
    title("entered Ada é");
    agent.tool("browser_fill", json!({ "ref": name, "value": "" }));
    for keys in ["shift+1", "shift+/", "shift+a", "7"] {
        agent.tool("browser_press_key", json!({ "ref": name, "keys": keys }));
    }
    agent.tool("browser_press_key", json!({ "ref": name, "keys": "enter" }));
    title("entered !?A7");
    agent.tool("browser_fill", json!({ "ref": name, "value": "" }));
    agent.tool("browser_press_key", json!({ "ref": name, "keys": "enter" }));
    title("entered");
    let (color, agree, day) = (
        at("combobox \"Color\""),
        at("checkbox \"Agree\""),
        at("\"Day\""),
    );
    agent.tool("browser_fill", json!({ "ref": color, "value": "Green" }));
    agent.tool("browser_fill", json!({ "ref": agree, "value": "true" }));
    agent.tool("browser_fill", json!({ "ref": day, "value": "2027-01-31" }));
    let values = agent.tool(
        "browser_evaluate",
        json!({
            "function": "(c, a, d) => `${c.value} ${a.checked} ${d.value}`",
            "refs": [color, agree, day],
        }),
    );
    assert_eq!(values, "\"g true 2027-01-31\"");
    let error = agent.error("browser_fill", json!({ "ref": color, "value": "Blue" }));
    assert!(error.contains("Red, Green"), "{error}");

    agent.tool(
        "browser_drag",
        json!({ "from_ref": at("button \"Parcel\""), "to_ref": at("button \"Shelf\"") }),
    );
    title("dropped parcel");
    // A drop that opens a dialog leaves the mouse free.
    agent.tool(
        "browser_evaluate",
        json!({ "function": "() => { document.getElementById('to').addEventListener('drop', \
() => alert('Got it'), { once: true }) }" }),
    );
    let dropped = agent.tool(
        "browser_drag",
        json!({ "from_ref": at("button \"Parcel\""), "to_ref": at("button \"Shelf\"") }),
    );
    assert!(dropped.contains("Got it"), "{dropped}");
    agent.tool("browser_dialog", json!({ "accept": true }));
    agent.tool("browser_click", json!({ "ref": at("button \"Press\"") }));
    title("clicked");
    agent.tool(
        "browser_drag",
        json!({ "from_ref": at("button \"Parcel\""), "to_ref": at("button \"Shelf\"") }),
    );
    title("dropped parcel");

    // Frames, in this process and in one of their own.
    for frame in ["Near", "Far"] {
        let button = at(&format!("button \"{frame} button\""));
        agent.tool("browser_click", json!({ "ref": button }));
        let pressed = agent.tool("browser_snapshot", json!({ "ref": button }));
        assert!(pressed.contains("button \"pressed\""), "{frame}: {pressed}");
        let field = at(&format!("textbox \"{frame} field\""));
        agent.tool("browser_fill", json!({ "ref": field, "value": frame }));
        let value = agent.tool(
            "browser_evaluate",
            json!({ "function": "el => el.value", "refs": [field] }),
        );
        assert_eq!(value, format!("\"{frame}\""));
    }

    let asked = agent.tool("browser_click", json!({ "ref": at("button \"Ask\"") }));
    assert!(asked.contains("Sure?"), "{asked}");
    let error = agent.error("browser_screenshot", json!({}));
    assert!(error.contains("browser_dialog"), "{error}");
    agent.tool("browser_dialog", json!({ "accept": true }));
    title("answer true");

    agent.tool("browser_click", json!({ "ref": at("button \"Later\"") }));
    agent.tool("browser_wait_for", json!({ "text": "Arrived" }));
    let error = agent.error(
        "browser_wait_for",
        json!({ "text": "Never", "timeout_seconds": 1 }),
    );
    assert!(error.contains("within 1 seconds"), "{error}");

    let console = agent.tool("browser_console", json!({}));
    assert!(
        console.contains("hello") && console.contains("a: 1"),
        "{console}"
    );
    let errors = agent.tool("browser_console", json!({ "errors_only": true }));
    assert!(
        errors.contains("went wrong") && !errors.contains("hello"),
        "{errors}"
    );
    let requests = agent.tool("browser_network", json!({}));
    let data = requests
        .lines()
        .find(|l| l.contains("/data?x=1"))
        .unwrap_or_else(|| panic!("{requests}"));
    let number: u64 = data.split(':').next().unwrap().parse().unwrap();
    let data = agent.tool("browser_network", json!({ "request": number }));
    assert!(
        data.contains("Status: 200") && data.contains("some data"),
        "{data}"
    );

    agent.tool(
        "browser_emulate",
        json!({ "width": 390, "height": 844, "mobile": true, "color_scheme": "dark" }),
    );
    let shown = agent.tool(
        "browser_evaluate",
        json!({ "function": "() => [screen.width, matchMedia('(prefers-color-scheme: dark)').matches]" }),
    );
    let shown: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(shown, json!([390, true]));
    let output = preview_output("browser-tools-test");
    let shot = |name: &str, args: serde_json::Value| {
        use base64::Engine as _;
        let content = agent.call("browser_screenshot", args).unwrap();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(content[0]["data"].as_str().unwrap())
            .unwrap();
        std::fs::write(output.join(name), &bytes).unwrap();
        image::load_from_memory(&bytes).unwrap().to_rgb8()
    };
    // The page is red at its top, blue at its bottom and green along its right
    // edge, so a picture that is cut off or repeats itself shows.
    let lime = |p: &image::Rgb<u8>| p[1] > 200 && p[0] < 90 && p[2] < 90;
    let edge_only = |shot: &image::RgbImage| {
        let y = shot.height() / 2;
        assert!(lime(shot.get_pixel(shot.width() - 2, y)), "no right edge");
        let inside = (0..shot.width() * 9 / 10).any(|x| lime(shot.get_pixel(x, y)));
        assert!(!inside, "the page repeats sideways");
    };
    let press = |want: &str| {
        let clear = json!({ "function": "() => { document.title = '' }" });
        agent.tool("browser_evaluate", clear);
        agent.tool("browser_click", json!({ "ref": at("button \"Press\"") }));
        title(want);
    };
    let phone = shot("phone.png", json!({}));
    assert_eq!(phone.dimensions(), (390, 844));
    edge_only(&phone);
    press("clicked");

    agent.tool(
        "browser_emulate",
        json!({ "width": 1280, "height": 800, "color_scheme": "auto" }),
    );
    let width = agent.tool(
        "browser_evaluate",
        json!({ "function": "() => innerWidth" }),
    );
    assert_eq!(width, "1280");
    edge_only(&shot("desktop.png", json!({})));
    press("clicked");

    agent.tool("browser_emulate", json!({ "reset_viewport": true }));
    press("clicked");
    let view = shot("view.png", json!({}));
    let full = shot("full.png", json!({ "full_page": true }));
    edge_only(&full);
    assert!(full.height() > view.height());
    let (mut last, x) = (0, full.width() - 20);
    for n in 0..20 {
        let blue = full.get_pixel(x, n * (full.height() - 1) / 19)[2];
        assert!(blue >= last, "the page repeats: {blue} after {last}");
        last = blue;
    }
    assert!(last > 250, "the page's end is missing: {last}");
    let button = shot("button.png", json!({ "ref": at("button \"Press\"") }));
    let (width, height) = button.dimensions();
    assert!(width > height && height < 100, "{width}x{height}");
    // All of its frame is there.
    let corner = button.get_pixel(width - 4, height / 2);
    assert!(corner[0] == corner[1], "the button is cut off: {corner:?}");

    // Going on leaves the old page's refs behind.
    let next = agent.tool("browser_navigate", json!({ "url": format!("{site}/next") }));
    assert!(next.contains("Next page"), "{next}");
    let error = agent.error("browser_click", json!({ "ref": at("button \"Press\"") }));
    assert!(error.contains("browser_snapshot"), "{error}");
    let back = agent.tool("browser_navigate", json!({ "action": "back" }));
    // Restored as it was left, with the title its last button gave it.
    assert!(back.contains("clicked"), "{back}");
    let again = agent.tool(
        "browser_navigate",
        json!({ "action": "reload", "ignore_cache": true }),
    );
    assert!(again.contains("Agent page"), "{again}");
    let error = agent.error("browser_navigate", json!({ "url": "http://127.0.0.1:1" }));
    assert!(error.contains("didn't load"), "{error}");

    agent.tool("browser_open", json!({ "url": format!("{site}/next") }));
    let pages = agent.tool("browser_pages", json!({}));
    assert_eq!(pages.lines().count(), 2, "{pages}");
    let second = page_id(&pages, "Next page");
    agent.tool("browser_close", json!({ "page": second }));
    let pages = agent.tool("browser_pages", json!({}));
    assert_eq!(pages.lines().count(), 1, "{pages}");
}

/// An agent's side of Girard's MCP server, used from a thread of its own.
struct AgentTools {
    url: String,
    headers: Vec<(String, String)>,
}

impl AgentTools {
    fn new(workspace: &Entity<Workspace>, session_id: &str, cx: &mut HeadlessAppContext) -> Self {
        let server = cx.update(|cx| {
            let peers = &workspace.read(cx).peers;
            let peers = peers.as_ref().expect("the peer server runs");
            peers.mcp_server(session_id)
        });
        let agent_core::McpTransport::Http { url, headers } = server.transport else {
            panic!("Girard's server speaks HTTP")
        };
        Self { url, headers }
    }

    /// Calls tool `name`; its content blocks, or its error.
    fn call(&self, name: &str, args: serde_json::Value) -> Result<Vec<serde_json::Value>, String> {
        let message = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": args },
        });
        let mut request = reqwest::Client::new().post(&self.url).json(&message);
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        let reply: serde_json::Value = crate::runtime::rt()
            .block_on(async { request.send().await.unwrap().json().await.unwrap() });
        let content = reply["result"]["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{name}: {reply}"))
            .clone();
        if reply["result"]["isError"] == true {
            return Err(content[0]["text"].as_str().unwrap_or_default().into());
        }
        Ok(content)
    }

    /// The text tool `name` answers, failing on a tool error.
    fn tool(&self, name: &str, args: serde_json::Value) -> String {
        let content = self
            .call(name, args.clone())
            .unwrap_or_else(|e| panic!("{name} {args}: {e}"));
        let text = content[0]["text"].as_str().unwrap_or_default().to_string();
        eprintln!("{name}: {text}");
        text
    }

    fn error(&self, name: &str, args: serde_json::Value) -> String {
        match self.call(name, args) {
            Err(error) => error,
            Ok(content) => panic!("{name} worked: {content:?}"),
        }
    }
}

/// The id `browser_pages` gives the page titled `title`.
fn page_id(pages: &str, title: &str) -> u64 {
    pages
        .lines()
        .find(|l| l.contains(title))
        .and_then(|l| l.split(':').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("a page id for {title} in {pages}"))
}

/// The ref of the element a snapshot shows as `what`, such as
/// `button "Press"`.
fn element_ref(snapshot: &str, what: &str) -> String {
    snapshot
        .lines()
        .find(|l| l.contains(what))
        .and_then(|l| l.split("[ref=").nth(1)?.split(']').next())
        .unwrap_or_else(|| panic!("{what} in {snapshot}"))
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
