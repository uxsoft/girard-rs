//! The controller without a relay: [`ClientCore`] against the host's own
//! [`HostCore`] and [`PairingFlow`], the transcript window, and the saved
//! computers.

use remote_protocol::{
    DeviceId, HostId,
    pairing::PairingOffer,
    relay::{ClientMessage, HostData, Peer, RelayError, RelayMessage},
    rpc::{
        Call, ErrorCode, HostMessage, ItemUpsert, NoticeLevel, PeerInfo, RemoteItem, Reply,
        Response, Role, SessionKind, SessionStatus, SessionSummary, Snapshot,
    },
};

use super::core::{ClientCore, ClientEvent, Out, Purpose, connect_url};
use super::hosts::{self, Hosts, PairedHost};
use super::keys::ControllerKeys;
use super::transcript::Window;
use crate::remote::devices::{Devices, PairedDevice};
use crate::remote::host::{Effect, Event, HostCore};
use crate::remote::keys::HostKeys;
use crate::remote::pairing::{Outcome, PairingFlow, PairingView};
use crate::remote::secure;
use crate::store;

const NOW: i64 = 1_800_000_000;
const RELAY: &str = "wss://relay.example.com";

fn host_info() -> PeerInfo {
    PeerInfo {
        name: "Workstation".into(),
        version: "0.1.38".into(),
        platform: "linux".into(),
    }
}

fn controls(out: &[Out]) -> Vec<ClientMessage> {
    out.iter()
        .filter_map(|o| match o {
            Out::Control(c) => Some(c.clone()),
            _ => None,
        })
        .collect()
}

fn client_frames(out: &[Out]) -> Vec<Vec<u8>> {
    out.iter()
        .filter_map(|o| match o {
            Out::Frame(f) => Some(f.clone()),
            _ => None,
        })
        .collect()
}

fn events(out: &[Out]) -> Vec<ClientEvent> {
    out.iter()
        .filter_map(|o| match o {
            Out::Event(e) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

/// Walks the client through the relay's challenge and `Ready`; its first
/// handshake message.
fn through_relay(client: &mut ClientCore, pairing: bool) -> Vec<u8> {
    let out = client.on_relay(RelayMessage::Challenge {
        nonce: [4; 32],
        relay: "test".into(),
    });
    match &controls(&out)[..] {
        [ClientMessage::AuthController { pairing_token, .. }] => {
            assert_eq!(pairing_token.is_some(), pairing)
        }
        other => panic!("expected AuthController, got {other:?}"),
    }
    let out = client.on_relay(RelayMessage::Ready);
    let frames = client_frames(&out);
    assert_eq!(frames.len(), 1);
    frames[0].clone()
}

fn pair_frames(out: &[secure::Out], channel: u32) -> Vec<Vec<u8>> {
    out.iter()
        .filter_map(|o| match o {
            secure::Out::Frame {
                channel: c,
                message,
            } if *c == channel => Some(message.clone()),
            _ => None,
        })
        .collect()
}

/// A controller that pasted `host`'s link and is waiting for approval:
/// the flow, the client, and the code the client showed.
fn pairing_waiting() -> (PairingFlow, ClientCore, ControllerKeys, String) {
    let host = HostKeys::generate();
    let offer =
        PairingOffer::new(RELAY.into(), host.noise.public, host.relay.public(), NOW).unwrap();
    let uri = offer.to_uri();
    let parsed = PairingOffer::parse(&uri, NOW).unwrap();
    let mut flow = PairingFlow::new(offer, host.noise.clone());
    let keys = ControllerKeys::generate();
    let mut client = ClientCore::new(
        keys.clone(),
        parsed.host.clone(),
        Purpose::Pair {
            offer: parsed,
            device_name: "Jan’s laptop".into(),
        },
        "laptop".into(),
    );
    let first = through_relay(&mut client, true);
    assert!(flow.on_opened(3, keys.relay.public()).is_empty());
    let reply = pair_frames(&flow.on_frame(3, &first), 3);
    let out = client.on_frame(&reply[0]);
    let [ClientEvent::Code(code)] = &events(&out)[..] else {
        panic!("expected the code, got {:?}", events(&out));
    };
    for frame in client_frames(&out) {
        assert!(flow.on_frame(3, &frame).is_empty());
    }
    (flow, client, keys, code.clone())
}

#[test]
fn pairing_shows_the_same_code_and_ends_in_the_hosts_role() {
    let (mut flow, mut client, keys, code) = pairing_waiting();
    let PairingView::Approve {
        name,
        code: host_code,
        platform,
        device_id,
    } = flow.view()
    else {
        panic!("expected an approval, got {:?}", flow.view());
    };
    assert_eq!(name, "Jan’s laptop");
    assert_eq!(host_code, code, "both screens show the same code");
    assert_eq!(platform, std::env::consts::OS);
    assert_eq!(device_id, keys.device_id().0);

    let (_, out) = flow
        .approve(Role::Full, [9; 32], host_info(), NOW + 5)
        .unwrap();
    let events: Vec<ClientEvent> = pair_frames(&out, 3)
        .iter()
        .flat_map(|f| events(&client.on_frame(f)))
        .collect();
    assert_eq!(
        events,
        [ClientEvent::Paired {
            role: Role::Full,
            host: host_info()
        }]
    );
}

#[test]
fn a_declined_pairing_says_so() {
    let (mut flow, mut client, _, _) = pairing_waiting();
    let out = flow.decline();
    let events: Vec<ClientEvent> = pair_frames(&out, 3)
        .iter()
        .flat_map(|f| events(&client.on_frame(f)))
        .collect();
    assert!(matches!(&events[..], [ClientEvent::Rejected(_)]));
    assert_eq!(flow.view(), PairingView::Finished(Outcome::Declined));
}

#[test]
fn a_link_for_another_host_fails_the_handshake() {
    let host = HostKeys::generate();
    let offer =
        PairingOffer::new(RELAY.into(), host.noise.public, host.relay.public(), NOW).unwrap();
    let mut flow = PairingFlow::new(offer.clone(), host.noise.clone());
    let mut wrong = offer.clone();
    wrong.secret = [7; 32];
    let keys = ControllerKeys::generate();
    let mut client = ClientCore::new(
        keys.clone(),
        offer.host.clone(),
        Purpose::Pair {
            offer: wrong,
            device_name: "laptop".into(),
        },
        "laptop".into(),
    );
    let first = through_relay(&mut client, true);
    flow.on_opened(3, keys.relay.public());
    let reply = pair_frames(&flow.on_frame(3, &first), 3);
    let out = if reply.is_empty() {
        Vec::new()
    } else {
        client.on_frame(&reply[0])
    };
    assert!(
        reply.is_empty() || matches!(&events(&out)[..], [ClientEvent::Broken(_)]),
        "a wrong secret never gets a code: {:?}",
        events(&out)
    );
}

/// A host with this controller paired as `role`, and a client through
/// `KK`, `Hello` and `Welcome`.
fn session(role: Role) -> (HostCore, ClientCore) {
    let host = HostKeys::generate();
    let keys = ControllerKeys::generate();
    let paired = PairedDevice {
        device_id: keys.device_id().0,
        name: "Jan’s laptop".into(),
        platform: "linux".into(),
        noise_public: keys.noise.public,
        relay_public: keys.relay.public(),
        role,
        paired_at: NOW,
        last_seen: None,
        apns_token: None,
        push_key_id: String::new(),
        push_enabled: true,
        push_finished: false,
    };
    let mut core = HostCore::new(
        host.clone(),
        RELAY.into(),
        Devices {
            devices: vec![paired],
        },
        host_info(),
    );
    core.on_relay(RelayMessage::Challenge {
        nonce: [1; 32],
        relay: "test".into(),
    });
    core.on_relay(RelayMessage::Ready);
    core.on_relay(RelayMessage::Opened {
        channel: 5,
        peer: Peer {
            relay_public: keys.relay.public(),
            pairing: false,
        },
    });
    let mut client = ClientCore::new(
        keys,
        host.host_id(),
        Purpose::Session {
            host_noise: host.noise.public,
        },
        "laptop".into(),
    );
    let first = through_relay(&mut client, false);
    let mut pending = vec![first];
    let mut welcomed = Vec::new();
    // Ping-pong until the client has nothing more to say.
    while !pending.is_empty() {
        let effects: Vec<Effect> = pending
            .drain(..)
            .flat_map(|message| {
                core.on_data(HostData {
                    channel: 5,
                    message,
                })
            })
            .collect();
        for frame in host_data(&effects) {
            let out = client.on_frame(&frame);
            welcomed.extend(events(&out));
            pending.extend(client_frames(&out));
        }
    }
    assert!(
        matches!(&welcomed[..], [ClientEvent::Welcome { role: r, host }] if *r == role && host.name == "Workstation"),
        "{welcomed:?}"
    );
    assert!(client.is_ready());
    (core, client)
}

fn host_data(effects: &[Effect]) -> Vec<Vec<u8>> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::Data(HostData {
                channel: 5,
                message,
            }) => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn send(core: &mut HostCore, out: Vec<Out>) -> Vec<Effect> {
    client_frames(&out)
        .into_iter()
        .flat_map(|message| {
            core.on_data(HostData {
                channel: 5,
                message,
            })
        })
        .collect()
}

#[test]
fn requests_reach_the_host_and_answers_come_back_by_id() {
    let (mut core, mut client) = session(Role::Full);
    let (id, out) = client
        .request(Call::SessionsList { project_id: None })
        .unwrap();
    let (other, out2) = client.request(Call::Ping).unwrap();
    assert_ne!(id, other);
    let effects = send(&mut core, out);
    let forwarded: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Event(Event::Request { request, .. }) => Some(request.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(forwarded.len(), 1);
    assert_eq!(forwarded[0].id, id);
    assert_eq!(forwarded[0].call, Call::SessionsList { project_id: None });

    // The host answers ping itself.
    let effects = send(&mut core, out2);
    let answers: Vec<ClientEvent> = host_data(&effects)
        .iter()
        .flat_map(|f| events(&client.on_frame(f)))
        .collect();
    assert_eq!(
        answers,
        [ClientEvent::Response(Response::ok(other, Reply::Pong))]
    );

    // The app's answer, and an event after it.
    let reply = core.send(
        5,
        &HostMessage::Response(Response::ok(id, Reply::Sessions { sessions: vec![] })),
    );
    let answers: Vec<ClientEvent> = host_data(&reply)
        .iter()
        .flat_map(|f| events(&client.on_frame(f)))
        .collect();
    assert_eq!(
        answers,
        [ClientEvent::Response(Response::ok(
            id,
            Reply::Sessions { sessions: vec![] }
        ))]
    );
}

#[test]
fn a_watching_controller_is_refused_on_the_host() {
    let (mut core, mut client) = session(Role::View);
    let (id, out) = client
        .request(Call::SessionStop {
            session_id: "s".into(),
        })
        .unwrap();
    let effects = send(&mut core, out);
    let answers: Vec<ClientEvent> = host_data(&effects)
        .iter()
        .flat_map(|f| events(&client.on_frame(f)))
        .collect();
    assert!(matches!(
        &answers[..],
        [ClientEvent::Response(Response { id: i, error: Some(e), .. })]
            if *i == id && e.code == ErrorCode::Forbidden
    ));
}

#[test]
fn requests_before_welcome_are_refused_at_once() {
    let host = HostKeys::generate();
    let mut client = ClientCore::new(
        ControllerKeys::generate(),
        host.host_id(),
        Purpose::Session {
            host_noise: host.noise.public,
        },
        "laptop".into(),
    );
    assert!(matches!(
        client.request(Call::Ping),
        Err((ErrorCode::Unavailable, _))
    ));
}

#[test]
fn a_relay_refusal_is_reported() {
    let host = HostKeys::generate();
    let mut client = ClientCore::new(
        ControllerKeys::generate(),
        host.host_id(),
        Purpose::Session {
            host_noise: host.noise.public,
        },
        "laptop".into(),
    );
    let out = client.on_relay(RelayMessage::Error {
        code: RelayError::Unavailable,
        message: String::new(),
    });
    assert!(matches!(
        &events(&out)[..],
        [ClientEvent::Refused {
            code: RelayError::Unavailable,
            ..
        }]
    ));
}

#[test]
fn connect_urls_name_the_host() {
    assert_eq!(
        connect_url("wss://relay.example.com/", "abc"),
        "wss://relay.example.com/v1/connect/abc"
    );
}

fn notice(text: &str) -> RemoteItem {
    RemoteItem::Notice {
        level: NoticeLevel::Info,
        text: text.into(),
    }
}

fn summary() -> SessionSummary {
    SessionSummary {
        id: "s".into(),
        project_id: None,
        title: "t".into(),
        kind: SessionKind::Chat,
        status: SessionStatus::Idle,
        harness: "claude".into(),
        model: None,
        ticket_id: None,
        updated_at: 0,
        attention: None,
    }
}

fn snapshot(first_ix: u32, total: u32, items: &[&str]) -> Snapshot {
    Snapshot {
        session: summary(),
        first_ix,
        total,
        items: items.iter().map(|t| notice(t)).collect(),
    }
}

fn texts(window: &Window) -> Vec<String> {
    window
        .items
        .iter()
        .map(|i| match i {
            RemoteItem::Notice { text, .. } => text.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn the_window_follows_upserts_rewinds_and_earlier_pages() {
    let mut window = Window::from_snapshot(&snapshot(2, 4, &["c", "d"]));
    window.apply(
        &[
            ItemUpsert {
                ix: 3,
                item: notice("D"),
            },
            ItemUpsert {
                ix: 4,
                item: notice("e"),
            },
        ],
        Some(5),
    );
    assert_eq!(texts(&window), ["c", "D", "e"]);
    assert_eq!(window.total, 5);

    // Rewound to three items: the rest goes.
    window.apply(&[], Some(3));
    assert_eq!(texts(&window), ["c"]);
    assert_eq!(window.total, 3);

    // An item before the window waits until that page is loaded.
    window.apply(
        &[ItemUpsert {
            ix: 0,
            item: notice("A"),
        }],
        None,
    );
    assert_eq!(texts(&window), ["c"]);

    window.prepend(&snapshot(0, 3, &["a", "b", "c?"]));
    assert_eq!(texts(&window), ["a", "b", "c"]);
    assert_eq!(window.first_ix, 0);
}

#[test]
fn computers_round_trip_and_keep_their_names() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().into());
    let host = HostKeys::generate();
    let paired = PairedHost {
        host_id: host.host_id().0,
        name: "Workstation".into(),
        platform: "linux".into(),
        version: "0.1.38".into(),
        relay_url: RELAY.into(),
        host_noise: host.noise.public,
        host_relay: host.relay.public(),
        role: Role::Full,
        paired_at: NOW,
        last_seen: None,
    };
    let mut saved = Hosts::default();
    saved.add(paired.clone());
    saved.get_mut(&paired.host_id).unwrap().name = "Big box".into();
    // Paired again: the name stays.
    saved.add(PairedHost {
        role: Role::View,
        ..paired.clone()
    });
    assert_eq!(saved.hosts.len(), 1);
    assert_eq!(saved.hosts[0].name, "Big box");
    assert_eq!(saved.hosts[0].role, Role::View);
    saved.save().unwrap();
    assert_eq!(Hosts::load(), (saved, None));
    assert!(hosts::path().ends_with("remote/hosts.json"));

    std::fs::write(hosts::path(), "{ nope").unwrap();
    let (loaded, error) = Hosts::load();
    assert!(loaded.hosts.is_empty() && error.is_some());
    let _ = DeviceId::from_relay_public(&host.relay.public());
    let _ = HostId::from_relay_public(&host.relay.public());
}
