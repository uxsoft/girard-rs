//! The host side without a relay: the devices file, pairing against an
//! in-memory controller that speaks `remote_protocol::noise`, and the
//! allow-list the relay is told.

use remote_protocol::{
    DeviceId, NoiseKeypair, RelayKey,
    noise::{Handshake, Side},
    pairing::PairingOffer,
    relay::{ClientMessage, HostData, Peer, RelayMessage},
    rpc::{HostMessage, PeerInfo, Role},
};

use super::devices::{self, Devices, PairedDevice};
use super::host::{Effect, Event, HostCore};
use super::keys::HostKeys;
use super::pairing::{Outcome, PairingFlow, PairingView};
use super::secure::Out;
use super::test_phone::Phone;
use crate::store;

const NOW: i64 = 1_800_000_000;
const RELAY: &str = "wss://relay.example.com";

fn peer_info() -> PeerInfo {
    PeerInfo {
        name: "test".into(),
        version: "1".into(),
        platform: "ios".into(),
    }
}

fn device(name: &str, role: Role) -> (PairedDevice, NoiseKeypair, RelayKey) {
    let noise = NoiseKeypair::generate();
    let relay = RelayKey::generate();
    let id = DeviceId::from_relay_public(&relay.public()).0;
    let device = PairedDevice {
        device_id: id.clone(),
        name: name.into(),
        platform: "ios".into(),
        noise_public: noise.public,
        relay_public: relay.public(),
        role,
        paired_at: NOW,
        last_seen: None,
        apns_token: Some("ab".repeat(32)),
        push_key_id: format!("push.{id}"),
        push_enabled: true,
        push_finished: false,
    };
    (device, noise, relay)
}

#[test]
fn devices_round_trip_without_push_keys() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().into());
    let (a, _, _) = device("Jan’s iPhone", Role::Full);
    let (b, _, _) = device("iPad mini", Role::View);
    let saved = Devices {
        devices: vec![a.clone(), b],
    };
    saved.save_as(&devices::path(), 1).unwrap();
    let (loaded, error) = Devices::load();
    assert_eq!(error, None);
    assert_eq!(loaded, saved);
    let text = std::fs::read_to_string(devices::path()).unwrap();
    assert!(text.contains(&a.device_id));
    assert!(
        !text.contains("push_key\""),
        "no push key in the file: {text}"
    );
    assert!(devices::path().ends_with("remote/devices.json"));
}

#[test]
fn an_unreadable_devices_file_is_never_saved_over() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().into());
    std::fs::create_dir_all(devices::path().parent().unwrap()).unwrap();
    std::fs::write(devices::path(), "{ not json").unwrap();
    let (loaded, error) = Devices::load();
    assert!(loaded.devices.is_empty());
    assert!(error.is_some());
}

fn frames(out: &[Out], channel: u32) -> Vec<Vec<u8>> {
    out.iter()
        .filter_map(|o| match o {
            Out::Frame {
                channel: c,
                message,
            } if *c == channel => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn offer(keys: &HostKeys) -> PairingOffer {
    PairingOffer::new(RELAY.into(), keys.noise.public, keys.relay.public(), NOW).unwrap()
}

/// A flow with a phone that scanned the code and asked to pair.
fn flow_awaiting_approval() -> (PairingFlow, Phone, String) {
    let keys = HostKeys::generate();
    let offer = offer(&keys);
    let secret = offer.secret;
    let mut flow = PairingFlow::new(offer.clone(), keys.noise.clone());
    let (mut phone, first) = Phone::scan(&offer, secret);
    assert!(flow.on_opened(7, phone.relay.public()).is_empty());
    let out = flow.on_frame(7, &first);
    let phone_code = phone.finish(&frames(&out, 7)[0]);
    for frame in phone.pair_request() {
        assert!(flow.on_frame(7, &frame).is_empty());
    }
    (flow, phone, phone_code)
}

#[test]
fn pairing_accepted_tells_the_phone_its_id_role_and_push_key() {
    let (mut flow, mut phone, phone_code) = flow_awaiting_approval();
    let PairingView::Approve { name, code, .. } = flow.view() else {
        panic!("expected an approval, got {:?}", flow.view());
    };
    assert_eq!(name, "Jan’s iPhone");
    assert_eq!(code, phone_code, "both screens show the same code");
    assert!(flow.pending().is_none(), "the token is spent once used");

    let push_key = [9; 32];
    let (device, out) = flow
        .approve(Role::View, push_key, peer_info(), NOW + 10)
        .unwrap();
    assert_eq!(out.last(), Some(&Out::Close(7)));
    let messages = phone.receive(&frames(&out, 7));
    let expected_id = DeviceId::from_relay_public(&phone.relay.public());
    assert!(matches!(
        &messages[..],
        [HostMessage::PairAccepted { device_id, role: Role::View, push_key: key, .. }]
            if *device_id == expected_id && *key == push_key
    ));
    assert_eq!(device.device_id, expected_id.0);
    assert_eq!(device.noise_public, phone.noise.public);
    assert_eq!(device.relay_public, phone.relay.public());
    assert_eq!(device.role, Role::View);
    assert!(matches!(
        flow.view(),
        PairingView::Finished(Outcome::Accepted { .. })
    ));
}

#[test]
fn pairing_declined_rejects_the_phone() {
    let (mut flow, mut phone, _) = flow_awaiting_approval();
    let out = flow.decline();
    assert_eq!(out.last(), Some(&Out::Close(7)));
    assert!(matches!(
        &phone.receive(&frames(&out, 7))[..],
        [HostMessage::PairRejected { .. }]
    ));
    assert_eq!(flow.view(), PairingView::Finished(Outcome::Declined));
    assert!(flow.pending().is_none());
}

#[test]
fn an_unused_offer_expires_after_five_minutes() {
    let keys = HostKeys::generate();
    let mut flow = PairingFlow::new(offer(&keys), keys.noise.clone());
    assert!(!flow.tick(NOW + 299));
    assert!(flow.pending().is_some());
    assert!(flow.tick(NOW + 301));
    assert_eq!(flow.view(), PairingView::Finished(Outcome::Expired));
    assert!(flow.pending().is_none());
    // Nobody gets in on a spent offer.
    assert_eq!(flow.on_opened(3, [3; 32]), vec![Out::Close(3)]);
}

#[test]
fn an_approval_waiting_past_expiry_stays() {
    let (mut flow, _, _) = flow_awaiting_approval();
    assert!(!flow.tick(NOW + 1_000));
    assert!(matches!(flow.view(), PairingView::Approve { .. }));
}

#[test]
fn a_wrong_secret_fails_and_spends_the_offer() {
    let keys = HostKeys::generate();
    let offer = offer(&keys);
    let mut flow = PairingFlow::new(offer.clone(), keys.noise.clone());
    flow.on_opened(4, [4; 32]);
    let (mut phone, first) = Phone::scan(&offer, [0xAA; 32]);
    // IKpsk2 mixes the secret in at the second message: the host can't
    // tell yet, but the phone can't read its answer, so no session forms.
    let out = flow.on_frame(4, &first);
    let reply = &frames(&out, 4)[0];
    assert!(phone.handshake.take().unwrap().read(reply).is_err());
    assert!(flow.pending().is_none(), "the token is spent once used");
    // Whatever the phone sends next doesn't open, and nothing gets approved.
    let out = flow.on_frame(4, &[0u8; 48]);
    assert_eq!(out, vec![Out::Close(4)]);
    assert!(matches!(
        flow.view(),
        PairingView::Finished(Outcome::Failed(_))
    ));
    assert!(
        flow.approve(Role::Full, [1; 32], peer_info(), NOW)
            .is_none()
    );
}

#[test]
fn a_phone_that_hangs_up_spends_the_offer() {
    let keys = HostKeys::generate();
    let offer = offer(&keys);
    let mut flow = PairingFlow::new(offer.clone(), keys.noise.clone());
    flow.on_opened(4, [4; 32]);
    flow.on_closed(4);
    assert!(matches!(
        flow.view(),
        PairingView::Finished(Outcome::Failed(_))
    ));
    assert!(flow.pending().is_none());
}

fn controls(effects: &[Effect]) -> Vec<ClientMessage> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Control(c) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

fn last_allow(effects: &[Effect]) -> (Vec<[u8; 32]>, usize) {
    controls(effects)
        .into_iter()
        .rev()
        .find_map(|c| match c {
            ClientMessage::Allow { devices, pairing } => Some((devices, pairing.len())),
            _ => None,
        })
        .expect("an Allow")
}

fn data(effects: &[Effect], channel: u32) -> Vec<Vec<u8>> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Data(HostData {
                channel: c,
                message,
            }) if *c == channel => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn ready_core(devices: Vec<PairedDevice>) -> (HostCore, HostKeys) {
    let keys = HostKeys::generate();
    let mut core = HostCore::new(keys.clone(), RELAY.into(), Devices { devices }, peer_info());
    let effects = core.on_relay(RelayMessage::Challenge {
        nonce: [1; 32],
        relay: "test".into(),
    });
    assert!(matches!(
        &controls(&effects)[..],
        [ClientMessage::AuthHost { .. }]
    ));
    let effects = core.on_relay(RelayMessage::Ready);
    assert_eq!(last_allow(&effects).1, 0);
    (core, keys)
}

#[test]
fn only_devices_with_a_token_and_the_switch_on_take_pushes() {
    use remote_protocol::rpc::AttentionKind;
    let (mut phone, _, _) = device("Jan’s iPhone", Role::Full);
    assert!(phone.takes(AttentionKind::Permission));
    assert!(!phone.takes(AttentionKind::Finished), "not asked for");
    phone.push_finished = true;
    assert!(phone.takes(AttentionKind::Finished));
    phone.push_enabled = false;
    assert!(!phone.takes_pushes());
    assert!(!phone.takes(AttentionKind::Permission));
    phone.push_enabled = true;
    phone.apns_token = None;
    assert!(!phone.takes(AttentionKind::Permission));
}

#[test]
fn pushes_go_out_once_the_relay_is_ready_and_their_results_come_back() {
    let push = ClientMessage::Push {
        id: 1,
        apns_token: "ab".repeat(32),
        sealed: vec![1, 2, 3],
        collapse_id: Some("s1".into()),
    };
    let keys = HostKeys::generate();
    let core = HostCore::new(keys, RELAY.into(), Devices::default(), peer_info());
    // Not signed in yet: refused at once, so nobody waits for an answer.
    assert_eq!(
        core.push(push.clone()),
        vec![Effect::Event(Event::PushResult {
            id: 1,
            ok: false,
            reason: Some("not_connected".into()),
        })]
    );

    let (mut core, _) = ready_core(Vec::new());
    assert_eq!(controls(&core.push(push.clone())), vec![push]);
    assert_eq!(
        core.on_relay(RelayMessage::PushResult {
            id: 1,
            ok: false,
            reason: Some("Unregistered".into()),
        }),
        vec![Effect::Event(Event::PushResult {
            id: 1,
            ok: false,
            reason: Some("Unregistered".into()),
        })]
    );
}

#[test]
fn allow_follows_pairing_and_revoking() {
    let (existing, _, _) = device("iPad mini", Role::View);
    let (mut core, keys) = ready_core(vec![existing.clone()]);

    // Offering a code lets its token through.
    let effects = core.start_pairing(NOW);
    assert_eq!(last_allow(&effects), (vec![existing.relay_public], 1));
    let Some(Effect::Event(Event::Pairing(Some(PairingView::Waiting { uri, .. })))) =
        effects.last()
    else {
        panic!("expected the QR code, got {effects:?}");
    };
    let offer = PairingOffer::parse(uri, NOW).unwrap();
    assert_eq!(offer.host, keys.host_id());

    // The phone pairs and is approved: its key is in, the token is out.
    let (mut phone, first) = Phone::scan(&offer, offer.secret);
    core.on_relay(RelayMessage::Opened {
        channel: 5,
        peer: Peer {
            relay_public: phone.relay.public(),
            pairing: true,
        },
    });
    let effects = core.on_data(HostData {
        channel: 5,
        message: first,
    });
    phone.finish(&data(&effects, 5)[0]);
    for frame in phone.pair_request() {
        core.on_data(HostData {
            channel: 5,
            message: frame,
        });
    }
    let waiting = DeviceId::from_relay_public(&phone.relay.public()).0;
    let effects = core.approve(&waiting, Role::Full, [3; 32], NOW);
    assert!(controls(&effects).contains(&ClientMessage::Close { channel: 5 }));
    let (allowed, pending) = last_allow(&effects);
    assert_eq!(pending, 0);
    assert_eq!(allowed, vec![existing.relay_public, phone.relay.public()]);
    let paired = effects
        .iter()
        .find_map(|e| match e {
            Effect::Event(Event::Paired(d)) => Some(d.clone()),
            _ => None,
        })
        .expect("the device to save");

    // The paired phone connects with KK, then is revoked: off the list,
    // and its channel closed.
    let mut kk = Handshake::new(
        Side::SessionController {
            device: &phone.noise,
            host_public: &keys.noise.public,
        },
        &keys.host_id(),
    )
    .unwrap();
    core.on_relay(RelayMessage::Opened {
        channel: 9,
        peer: Peer {
            relay_public: phone.relay.public(),
            pairing: false,
        },
    });
    let effects = core.on_data(HostData {
        channel: 9,
        message: kk.write(b"").unwrap(),
    });
    kk.read(&data(&effects, 9)[0]).unwrap();
    let effects = core.set_devices(Devices {
        devices: vec![existing.clone()],
    });
    assert_eq!(last_allow(&effects), (vec![existing.relay_public], 0));
    assert!(controls(&effects).contains(&ClientMessage::Close { channel: 9 }));
    let _ = paired;
}

#[test]
fn a_paired_device_gets_welcome_with_its_role() {
    let (paired, noise, relay) = device("Jan’s iPhone", Role::View);
    let (mut core, keys) = ready_core(vec![paired.clone()]);
    core.on_relay(RelayMessage::Opened {
        channel: 2,
        peer: Peer {
            relay_public: relay.public(),
            pairing: false,
        },
    });
    let mut kk = Handshake::new(
        Side::SessionController {
            device: &noise,
            host_public: &keys.noise.public,
        },
        &keys.host_id(),
    )
    .unwrap();
    let effects = core.on_data(HostData {
        channel: 2,
        message: kk.write(b"").unwrap(),
    });
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::Event(Event::Seen { device_id, .. }) if *device_id == paired.device_id
    )));
    kk.read(&data(&effects, 2)[0]).unwrap();
    let mut phone = Phone::connected(noise, relay, kk.into_session().unwrap());
    let hello = super::test_phone::hello();
    let mut replies = Vec::new();
    for frame in phone.send(&hello) {
        replies.extend(data(
            &core.on_data(HostData {
                channel: 2,
                message: frame,
            }),
            2,
        ));
    }
    assert!(matches!(
        &phone.receive(&replies)[..],
        [HostMessage::Welcome {
            role: Role::View,
            ..
        }]
    ));
}

#[test]
fn a_stranger_is_closed() {
    let (mut core, _) = ready_core(Vec::new());
    let effects = core.on_relay(RelayMessage::Opened {
        channel: 1,
        peer: Peer {
            relay_public: [7; 32],
            pairing: false,
        },
    });
    assert_eq!(
        controls(&effects),
        vec![ClientMessage::Close { channel: 1 }]
    );
    // A pairing peer with no offer out, too.
    let effects = core.on_relay(RelayMessage::Opened {
        channel: 2,
        peer: Peer {
            relay_public: [7; 32],
            pairing: true,
        },
    });
    assert_eq!(
        controls(&effects),
        vec![ClientMessage::Close { channel: 2 }]
    );
}

#[test]
fn a_role_change_closes_the_devices_channels() {
    let (paired, noise, relay) = device("Jan’s iPhone", Role::Full);
    let (mut core, keys) = ready_core(vec![paired.clone()]);
    core.on_relay(RelayMessage::Opened {
        channel: 3,
        peer: Peer {
            relay_public: relay.public(),
            pairing: false,
        },
    });
    let mut kk = Handshake::new(
        Side::SessionController {
            device: &noise,
            host_public: &keys.noise.public,
        },
        &keys.host_id(),
    )
    .unwrap();
    core.on_data(HostData {
        channel: 3,
        message: kk.write(b"").unwrap(),
    });
    let mut changed = Devices {
        devices: vec![paired.clone()],
    };
    assert!(changed.set_role(&paired.device_id, Role::View));
    let effects = core.set_devices(changed);
    assert!(controls(&effects).contains(&ClientMessage::Close { channel: 3 }));
}

#[test]
fn reconnect_waits_double_up_to_a_minute() {
    use super::socket::backoff;
    assert_eq!(backoff(0, 0.5).as_secs_f64(), 1.0);
    assert_eq!(backoff(3, 0.5).as_secs_f64(), 8.0);
    assert_eq!(backoff(20, 0.5).as_secs_f64(), 60.0);
    assert!(backoff(20, 0.0).as_secs_f64() >= 45.0);
    assert!(backoff(20, 1.0).as_secs_f64() <= 75.0);
    assert_eq!(
        super::host::host_url("wss://relay.example.com/"),
        "wss://relay.example.com/v1/host"
    );
}

#[test]
fn the_qr_code_carries_the_offer() {
    let keys = HostKeys::generate();
    let (width, modules) = super::pairing::qr_modules(&offer(&keys).to_uri()).unwrap();
    assert_eq!(modules.len(), width * width);
    assert!(width >= 21);
}

#[test]
fn a_device_must_pair_with_the_key_it_connected_with() {
    let keys = HostKeys::generate();
    let offer = offer(&keys);
    let mut flow = PairingFlow::new(offer.clone(), keys.noise.clone());
    let (mut phone, first) = Phone::scan(&offer, offer.secret);
    // The relay authenticated another key than the request names, as when
    // someone claims an already paired device's id.
    flow.on_opened(7, [0x55; 32]);
    let out = flow.on_frame(7, &first);
    phone.finish(&frames(&out, 7)[0]);
    let mut closed = Vec::new();
    for frame in phone.pair_request() {
        closed.extend(flow.on_frame(7, &frame));
    }
    assert_eq!(closed, vec![Out::Close(7)]);
    assert!(matches!(
        flow.view(),
        PairingView::Finished(Outcome::Failed(_))
    ));
    assert!(
        flow.approve(Role::Full, [1; 32], peer_info(), NOW)
            .is_none()
    );
}

fn pairing_events(effects: &[Effect]) -> Vec<Option<PairingView>> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Event(Event::Pairing(view)) => Some(view.clone()),
            _ => None,
        })
        .collect()
}

/// Pairs a phone through `core`; the device id it got.
fn pair_through(core: &mut HostCore, channel: u32) -> String {
    let effects = core.start_pairing(NOW);
    let Some(Some(PairingView::Waiting { uri, .. })) = pairing_events(&effects).pop() else {
        panic!("expected the QR code");
    };
    let offer = PairingOffer::parse(&uri, NOW).unwrap();
    let (mut phone, first) = Phone::scan(&offer, offer.secret);
    core.on_relay(RelayMessage::Opened {
        channel,
        peer: Peer {
            relay_public: phone.relay.public(),
            pairing: true,
        },
    });
    let effects = core.on_data(HostData {
        channel,
        message: first,
    });
    phone.finish(&data(&effects, channel)[0]);
    for frame in phone.pair_request() {
        core.on_data(HostData {
            channel,
            message: frame,
        });
    }
    let id = DeviceId::from_relay_public(&phone.relay.public()).0;
    let effects = core.approve(&id, Role::Full, [3; 32], NOW);
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Event(Event::Paired(_))))
    );
    id
}

#[test]
fn a_new_offer_after_pairing_shows_no_stale_outcome() {
    let (mut core, _) = ready_core(Vec::new());
    pair_through(&mut core, 5);
    // The next "Pair a device" sees only the new code.
    let effects = core.start_pairing(NOW + 60);
    let views = pairing_events(&effects);
    assert_eq!(views.len(), 1, "{views:?}");
    assert!(matches!(views[0], Some(PairingView::Waiting { .. })));
    // Closing that dialog withdraws the code and shows none.
    let effects = core.cancel_pairing();
    assert_eq!(pairing_events(&effects), vec![None]);
    assert_eq!(last_allow(&effects).1, 0);
}

#[test]
fn a_late_approval_is_refused_so_its_push_key_is_dropped() {
    let (mut core, _) = ready_core(Vec::new());
    // Nothing is waiting: the hub is told, to forget the key it saved.
    let effects = core.approve("someone", Role::Full, [1; 32], NOW);
    assert_eq!(
        effects,
        vec![Effect::Event(Event::ApproveRefused {
            device_id: "someone".into()
        })]
    );
    // Nor is a device other than the one waiting let in.
    let paired = pair_through(&mut core, 5);
    let effects = core.approve(&paired, Role::Full, [1; 32], NOW);
    assert!(matches!(
        &effects[..],
        [Effect::Event(Event::ApproveRefused { .. })]
    ));
}

#[test]
fn a_refusal_outlives_the_close_that_follows_it() {
    let (mut core, _) = ready_core(Vec::new());
    core.on_relay(RelayMessage::Error {
        code: remote_protocol::relay::RelayError::Unauthorized,
        message: String::new(),
    });
    core.disconnected();
    assert_eq!(
        core.take_refusal().as_deref(),
        Some("The relay didn't accept this computer's key.")
    );
    assert_eq!(core.take_refusal(), None);
}

#[test]
fn activity_survives_pruning_and_appends() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("activity.jsonl");
    let entry = |at: i64, what: &str| super::audit::ActivityEntry {
        at,
        device_id: "d".into(),
        device_name: "Phone".into(),
        what: what.into(),
        ..Default::default()
    };
    super::audit::append(&path, &entry(NOW - 40 * 86_400, "Old"));
    super::audit::append(&path, &entry(NOW - 60, "Paired"));
    super::audit::append(&path, &entry(NOW, "Connected"));
    let loaded = super::audit::load(&path, NOW);
    let whats: Vec<&str> = loaded.iter().map(|e| e.what.as_str()).collect();
    assert_eq!(whats, vec!["Connected", "Paired"]);
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
}

#[test]
fn an_older_devices_save_never_lands_last() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("devices.json");
    let (a, _, _) = device("A", Role::Full);
    let newer = Devices { devices: vec![a] };
    newer.save_as(&path, u64::MAX - 1).unwrap();
    Devices::default().save_as(&path, u64::MAX - 2).unwrap();
    let saved: Devices = store::read_json(&path).unwrap();
    assert_eq!(saved, newer);
}

/// A paired device with an open `KK` session on `channel`.
fn open_session(role: Role, channel: u32) -> (HostCore, Phone, String) {
    let (paired, noise, relay) = device("Jan’s iPhone", role);
    let (mut core, keys) = ready_core(vec![paired.clone()]);
    core.on_relay(RelayMessage::Opened {
        channel,
        peer: Peer {
            relay_public: relay.public(),
            pairing: false,
        },
    });
    let (mut kk, first) = Phone::dial(&noise, &keys.noise.public, &keys.host_id());
    let effects = core.on_data(HostData {
        channel,
        message: first,
    });
    kk.read(&data(&effects, channel)[0]).unwrap();
    let phone = Phone::connected(noise, relay, kk.into_session().unwrap());
    (core, phone, paired.device_id)
}

fn say_hello(core: &mut HostCore, phone: &mut Phone, channel: u32) {
    let effects = feed(core, channel, phone.send(&super::test_phone::hello()));
    assert!(matches!(
        &phone.receive(&data(&effects, channel))[..],
        [HostMessage::Welcome { .. }]
    ));
}

/// Feeds `frames` to `core`; every effect.
fn feed(core: &mut HostCore, channel: u32, frames: Vec<Vec<u8>>) -> Vec<Effect> {
    frames
        .into_iter()
        .flat_map(|message| core.on_data(HostData { channel, message }))
        .collect()
}

fn forwarded(effects: &[Effect]) -> Vec<rpc::Request> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Event(Event::Request { request, .. }) => Some(request.clone()),
            _ => None,
        })
        .collect()
}

fn responses(phone: &mut Phone, effects: &[Effect], channel: u32) -> Vec<rpc::Response> {
    phone
        .receive(&data(effects, channel))
        .into_iter()
        .filter_map(|m| match m {
            HostMessage::Response(r) => Some(r),
            _ => None,
        })
        .collect()
}

use remote_protocol::rpc::{self, Call, ErrorCode};

#[test]
fn requests_wait_for_hello() {
    let (mut core, mut phone, _) = open_session(Role::Full, 4);
    let effects = feed(&mut core, 4, phone.request(1, Call::ProjectsList));
    assert!(forwarded(&effects).is_empty());
    let [response] = &responses(&mut phone, &effects, 4)[..] else {
        panic!("expected one response");
    };
    assert_eq!(response.error.as_ref().unwrap().code, ErrorCode::Invalid);
}

#[test]
fn ping_is_answered_by_the_host_and_the_rest_goes_to_the_app() {
    let (mut core, mut phone, device_id) = open_session(Role::View, 4);
    say_hello(&mut core, &mut phone, 4);
    let effects = feed(&mut core, 4, phone.request(1, Call::Ping));
    assert!(forwarded(&effects).is_empty());
    assert_eq!(
        responses(&mut phone, &effects, 4)[0].ok,
        Some(rpc::Reply::Pong)
    );
    let effects = feed(&mut core, 4, phone.request(2, Call::AttentionList));
    assert!(matches!(
        &effects[..],
        [Effect::Event(Event::Request { channel: 4, device_id: id, role: Role::View, request })]
            if *id == device_id && request.id == 2 && request.call == Call::AttentionList
    ));
}

#[test]
fn a_device_that_only_watches_cant_act() {
    let (mut core, mut phone, _) = open_session(Role::View, 4);
    say_hello(&mut core, &mut phone, 4);
    let calls = [
        Call::SessionSend {
            session_id: "s".into(),
            text: "hi".into(),
            images: Vec::new(),
        },
        Call::SessionStop {
            session_id: "s".into(),
        },
        Call::TicketMove {
            ticket_id: "t".into(),
            stage: rpc::Stage::Todo,
        },
    ];
    for (id, call) in calls.into_iter().enumerate() {
        let effects = feed(&mut core, 4, phone.request(id as u64, call));
        assert!(forwarded(&effects).is_empty(), "nothing reaches the app");
        let response = &responses(&mut phone, &effects, 4)[0];
        assert_eq!(response.error.as_ref().unwrap().code, ErrorCode::Forbidden);
    }
    // Its own push token is the one change it may make.
    let effects = feed(
        &mut core,
        4,
        phone.request(
            9,
            Call::DeviceSetPush {
                apns_token: None,
                finished: false,
            },
        ),
    );
    assert_eq!(forwarded(&effects).len(), 1);
}

#[test]
fn answers_and_events_reach_only_open_sessions() {
    let (mut core, mut phone, _) = open_session(Role::Full, 4);
    say_hello(&mut core, &mut phone, 4);
    let event = HostMessage::Event(rpc::Event::SessionRemoved {
        session_id: "s".into(),
    });
    let effects = core.broadcast(&event);
    assert_eq!(phone.receive(&data(&effects, 4)), vec![event.clone()]);
    assert!(core.send(77, &event).is_empty(), "no such channel");
    // Closing tells the app, which drops what the device subscribed to.
    let effects = core.on_relay(RelayMessage::Closed { channel: 4 });
    assert!(effects.contains(&Effect::Event(Event::Closed { channel: 4 })));
    assert!(core.send(4, &event).is_empty());
}

#[test]
fn a_lost_socket_closes_every_session() {
    let (mut core, mut phone, _) = open_session(Role::Full, 4);
    say_hello(&mut core, &mut phone, 4);
    let effects = core.disconnected();
    assert!(effects.contains(&Effect::Event(Event::Closed { channel: 4 })));
}
