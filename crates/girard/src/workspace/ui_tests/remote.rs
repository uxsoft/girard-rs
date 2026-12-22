//! Remote access settings.

use super::*;
use crate::movable_dialog::FitChildExt as _;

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
    let _offline = crate::workspace::OfflineWorkspaces::new();
    let mut cx = plain_cx();
    let (handle, workspace) = cx.open_workspace((1240., 1000.));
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
                    .fit_child(shown.clone())
            });
            page
        })
        .unwrap();
    let hub = cx.update(remote::hub);
    let frame = |cx: &mut HeadlessAppContext| {
        cx.run_until_parked();
        cx.redraw(handle);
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
    let output = preview_output("remote-access-ui-test");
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
        let mut cx = preview_cx(mode);
        cx.update(|cx| {
            crate::girard_tools::init(cx);
        });
        let (handle, workspace) = cx.open_workspace((1240., 1000.));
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
                        .fit_child(shown.clone())
                });
                page
            })
            .unwrap();
        let shot = |name: &str, cx: &mut HeadlessAppContext| {
            cx.frames(handle, 3, Duration::from_millis(250));
            cx.save_shot(handle, output.join(format!("{name}-{appearance}.png")));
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
    let mut cx = plain_cx();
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
