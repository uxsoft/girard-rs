//! Girard controlling Girard: two in-process apps, a host and a controller,
//! each with its own workspace, talking through a real relay started here
//! (`crates/relay`) over real sockets. The keychain is in memory.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use gpui_kit::test::TestWindowExt as _;
use remote_protocol::rpc::{Decision as RemoteDecision, RemoteItem, Role};
use serde_json::json;

use super::remote_tests::Seed;
use super::*;
use crate::assets::Assets;
use crate::remote::client::conn::ConnStatus;
use crate::remote::client::keys::ControllerKeys;
use crate::remote::client::{self, PairState};
use crate::remote::host::HostStatus;
use crate::remote::pairing::PairingView;
use crate::remote::{self, keys::HostKeys};
use crate::store::{ChatItem, Decision};

/// A relay on a free loopback port, on the shared runtime; its `ws://` URL.
fn start_relay() -> String {
    let config = relay::RelayConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        apns: relay::config::ApnsMode::Off,
        limits: relay::config::Limits {
            connects_per_ip_minute: 10_000,
            pushes_per_host_minute: 10_000,
            ..Default::default()
        },
        trust_proxy: false,
        push_secret: None,
    };
    let app = relay::router(&config)
        .unwrap()
        .into_make_service_with_connect_info::<SocketAddr>();
    let listener = crate::runtime::rt()
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let addr = listener.local_addr().unwrap();
    crate::runtime::rt().spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("ws://{addr}")
}

/// One Girard: an app, its window and its workspace.
struct Girard {
    cx: HeadlessAppContext,
    handle: AnyWindowHandle,
    workspace: Entity<Workspace>,
}

impl Girard {
    fn start() -> Self {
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
            .open_window(size(px(1100.), px(720.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap()
            .into();
        Self {
            cx,
            handle,
            workspace: workspace.unwrap(),
        }
    }

    /// Lets it run a little and draws a frame.
    fn step(&mut self) {
        self.cx.run_until_parked();
        self.cx.advance_clock(Duration::from_millis(50));
        self.cx.run_until_parked();
        self.cx
            .update_window(self.handle, |_, window, cx| window.render_frame(cx))
            .unwrap();
    }

    fn click(&mut self, id: &str) {
        let id = SharedString::from(id.to_string());
        self.cx
            .update_window(self.handle, |_, window, cx| window.click(id, cx))
            .unwrap();
    }
}

/// Runs both apps (and the sockets between them) until `done` holds.
fn pump_until(
    host: &mut Girard,
    controller: &mut Girard,
    what: &str,
    mut done: impl FnMut(&mut Girard, &mut Girard) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        host.step();
        controller.step();
        if done(host, controller) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[::core::prelude::v1::test]
fn two_girards_pair_list_subscribe_and_answer_a_card_through_a_real_relay() {
    secrets::use_memory_store();
    let seed = Seed::new();
    let session_id = seed.session(
        "Fix the login redirect",
        vec![ChatItem::User {
            text: "Fix the redirect and run the auth tests.".into(),
            presentation: None,
            attachments: Vec::new(),
        }],
    );
    let relay_url = start_relay();

    // The workstation: hosting through the relay.
    let mut host = Girard::start();
    let host_keys = HostKeys::generate();
    let host_id = host_keys.host_id().0;
    host.cx.update(|cx| {
        remote::hub(cx).update(cx, |hub, cx| {
            hub.start_with_relay(host_keys, relay_url.clone(), cx)
        })
    });
    // The laptop: a controller with keys of its own.
    let mut laptop = Girard::start();
    laptop.cx.update(|cx| {
        client::computers(cx).update(cx, |c, _| {
            c.use_keys_for_test(ControllerKeys::generate(), "Laptop")
        })
    });
    pump_until(
        &mut host,
        &mut laptop,
        "the host on the relay",
        |host, _| {
            host.cx
                .update(|cx| *remote::hub(cx).read(cx).status() == HostStatus::Connected)
        },
    );

    // Pair: the host offers a link, the laptop pastes it.
    host.cx
        .update(|cx| remote::hub(cx).update(cx, |hub, cx| hub.start_pairing(cx)));
    let mut uri = String::new();
    pump_until(&mut host, &mut laptop, "a pairing link", |host, _| {
        host.cx
            .update(|cx| match remote::hub(cx).read(cx).pairing() {
                Some(PairingView::Waiting { uri: link, .. }) => {
                    uri = link.clone();
                    true
                }
                _ => false,
            })
    });
    assert!(uri.starts_with("girard-pair:v1?"));
    laptop
        .cx
        .update(|cx| client::computers(cx).update(cx, |c, cx| c.pair(&uri, "Laptop".into(), cx)));
    let (mut laptop_code, mut host_code) = (String::new(), String::new());
    pump_until(&mut host, &mut laptop, "both codes", |host, laptop| {
        if let Some(PairState::Code(code)) = laptop
            .cx
            .update(|cx| client::computers(cx).read(cx).pairing().cloned())
        {
            laptop_code = code;
        }
        if let Some(PairingView::Approve { code, name, .. }) = host
            .cx
            .update(|cx| remote::hub(cx).read(cx).pairing().cloned())
        {
            assert_eq!(name, "Laptop");
            host_code = code;
        }
        !laptop_code.is_empty() && !host_code.is_empty()
    });
    assert_eq!(laptop_code, host_code, "both screens show the same code");
    host.cx
        .update(|cx| remote::hub(cx).update(cx, |hub, cx| hub.approve(Role::Full, cx)));

    // Paired, then connected with `KK`, and the workstation's sessions
    // listed.
    pump_until(&mut host, &mut laptop, "the laptop online", |_, laptop| {
        laptop.cx.update(|cx| {
            let computers = client::computers(cx).read(cx);
            matches!(computers.pairing(), Some(PairState::Paired { .. }))
                && computers.computer(&host_id).is_some_and(|c| {
                    c.status == ConnStatus::Online
                        && c.role == Role::Full
                        && c.sessions.iter().any(|s| s.id == session_id)
                        && c.projects.iter().any(|p| p.name == "Girard")
                })
        })
    });
    // A card arrives on the workstation, and the laptop hears it needs you.
    host.cx.update(|cx| {
        let session = host
            .workspace
            .read(cx)
            .session_by_id(&session_id, cx)
            .unwrap();
        session.update(cx, |s, cx| {
            s.ensure_transcript(cx);
            s.preview_arrive(
                ChatItem::Permission {
                    request_id: "p1".into(),
                    tool_name: "Bash".into(),
                    input: json!({"command": "cargo nextest run -p auth"}),
                    reason: None,
                    suggestions: serde_json::Value::Null,
                    mcp_server: None,
                    decision: Decision::Pending,
                },
                cx,
            );
        })
    });
    // The waiting card, in what needs you there.
    pump_until(
        &mut host,
        &mut laptop,
        "the card in attention",
        |_, laptop| {
            laptop.cx.update(|cx| {
                client::computers(cx)
                    .read(cx)
                    .computer(&host_id)
                    .is_some_and(|c| c.attention.iter().any(|a| a.session_id == session_id))
            })
        },
    );

    // Subscribe: the session's row in the sidebar opens it.
    laptop.click(&format!("remote-session-{host_id}-{session_id}"));
    pump_until(&mut host, &mut laptop, "the transcript", |_, laptop| {
        laptop.cx.update(|cx| {
            let Some(view) = laptop.workspace.read(cx).remote_view.clone() else {
                return false;
            };
            let transcript = view.read(cx).transcript.clone();
            let t = transcript.read(cx);
            t.loaded
                && matches!(
                    t.window.items.get(1),
                    Some(RemoteItem::Permission {
                        decision: RemoteDecision::Pending,
                        ..
                    })
                )
        })
    });
    // The host sees it followed.
    pump_until(&mut host, &mut laptop, "the host's watcher", |host, _| {
        host.cx
            .update(|cx| host.workspace.read(cx).remote_watchers(&session_id) == ["Laptop"])
    });

    // Answer the card from the laptop.
    laptop.click("remote-allow-1");
    pump_until(
        &mut host,
        &mut laptop,
        "the card answered",
        |host, laptop| {
            let on_host = host.cx.update(|cx| {
                let workspace = host.workspace.read(cx);
                let Some(session) = workspace.session_by_id(&session_id, cx) else {
                    return false;
                };
                let s = session.read(cx);
                matches!(
                    s.record.items.get(1),
                    Some(ChatItem::Permission {
                        decision: Decision::Allowed,
                        ..
                    })
                ) && s
                    .record
                    .remote_marks
                    .get("p1")
                    .is_some_and(|m| m.device == "Laptop")
            });
            let on_laptop = laptop.cx.update(|cx| {
                let Some(view) = laptop.workspace.read(cx).remote_view.clone() else {
                    return false;
                };
                let transcript = view.read(cx).transcript.clone();
                matches!(
                    transcript.read(cx).window.items.get(1),
                    Some(RemoteItem::Permission {
                        decision: RemoteDecision::Allowed,
                        ..
                    })
                )
            });
            on_host && on_laptop
        },
    );
}
