//! The relay over real sockets: authentication, splicing, pairing tokens,
//! refusals, limits and the health check.

mod common;

use common::{Client, Host, controller, error_code, limits, ready_controller, start, unix_now};
use remote_protocol::{
    HostId, NoiseKeypair, RelayKey,
    noise::{Handshake, Side},
    pairing,
    relay::{
        AuthRole, ClientMessage, HostData, MAX_CONTROL, MAX_CONTROLLER_FRAME, MAX_HOST_FRAME,
        PendingPairing, RelayError, RelayMessage, auth_message,
    },
};

#[tokio::test]
async fn kk_session_splices_end_to_end() {
    let addr = start(limits()).await;
    let host_key = RelayKey::generate();
    let device_key = RelayKey::generate();
    let host_noise = NoiseKeypair::generate();
    let device_noise = NoiseKeypair::generate();
    let mut host = Host::connect(addr, &host_key).await;
    host.allow(vec![device_key.public()], vec![]).await;

    let mut phone = ready_controller(addr, &host.id, &device_key).await;
    let channel = host.expect_opened(device_key.public(), false).await;

    let mut initiator = Handshake::new(
        Side::SessionController {
            device: &device_noise,
            host_public: &host_noise.public,
        },
        &host.id,
    )
    .unwrap();
    let mut responder = Handshake::new(
        Side::SessionHost {
            host: &host_noise,
            device_public: &device_noise.public,
        },
        &host.id,
    )
    .unwrap();

    phone.send_binary(initiator.write(b"").unwrap()).await;
    let first = HostData::decode(&host.client.recv_binary().await).unwrap();
    assert_eq!(first.channel, channel);
    responder.read(&first.message).unwrap();
    let second = HostData {
        channel,
        message: responder.write(b"").unwrap(),
    };
    host.client.send_binary(second.encode()).await;
    initiator.read(&phone.recv_binary().await).unwrap();

    let mut phone_session = initiator.into_session().unwrap();
    let mut host_session = responder.into_session().unwrap();
    assert_eq!(
        phone_session.handshake_hash(),
        host_session.handshake_hash()
    );

    phone
        .send_binary(phone_session.seal(b"hello host").unwrap())
        .await;
    let data = HostData::decode(&host.client.recv_binary().await).unwrap();
    assert_eq!(host_session.open(&data.message).unwrap(), b"hello host");

    let reply = HostData {
        channel,
        message: host_session.seal(b"hello phone").unwrap(),
    };
    host.client.send_binary(reply.encode()).await;
    assert_eq!(
        phone_session.open(&phone.recv_binary().await).unwrap(),
        b"hello phone"
    );
}

#[tokio::test]
async fn pairing_token_works_once() {
    let addr = start(limits()).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    let token = pairing::token_hash(&[7; 32]);
    host.allow(
        vec![],
        vec![PendingPairing {
            token_hash: token,
            expires_at: unix_now() + 300,
        }],
    )
    .await;

    let phone = RelayKey::generate();
    let (_paired, answer) = controller(addr, &host.id, &phone, Some(token)).await;
    assert_eq!(
        serde_json::from_str::<RelayMessage>(&answer).unwrap(),
        RelayMessage::Ready
    );
    host.expect_opened(phone.public(), true).await;

    let (mut again, answer) = controller(addr, &host.id, &phone, Some(token)).await;
    assert_eq!(error_code(&answer), RelayError::Unavailable);
    again.expect_closed().await;
    let (mut other, answer) = controller(addr, &host.id, &RelayKey::generate(), Some(token)).await;
    assert_eq!(error_code(&answer), RelayError::Unavailable);
    other.expect_closed().await;
}

#[tokio::test]
async fn expired_pairing_token_is_refused() {
    let addr = start(limits()).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    let token = pairing::token_hash(&[8; 32]);
    host.allow(
        vec![],
        vec![PendingPairing {
            token_hash: token,
            expires_at: unix_now() - 1,
        }],
    )
    .await;
    let (mut phone, answer) = controller(addr, &host.id, &RelayKey::generate(), Some(token)).await;
    assert_eq!(error_code(&answer), RelayError::Unavailable);
    phone.expect_closed().await;
}

#[tokio::test]
async fn refusals_are_identical() {
    let addr = start(limits()).await;
    let phone = RelayKey::generate();
    let mut answers = Vec::new();

    // A host that allows someone else.
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.allow(vec![RelayKey::generate().public()], vec![])
        .await;
    let (mut c, answer) = controller(addr, &host.id, &phone, Some([1; 32])).await;
    c.expect_closed().await;
    answers.push(answer);

    // A host that hasn't sent its allow-list yet.
    let fresh = Host::connect(addr, &RelayKey::generate()).await;
    let (mut c, answer) = controller(addr, &fresh.id, &phone, None).await;
    c.expect_closed().await;
    answers.push(answer);

    // A host that has gone offline.
    let gone = host.id.clone();
    host.client.close().await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let (mut c, answer) = controller(addr, &gone, &phone, None).await;
    c.expect_closed().await;
    answers.push(answer);

    // A host id no one has used.
    let unknown = HostId::from_relay_public(&RelayKey::generate().public());
    let (mut c, answer) = controller(addr, &unknown, &phone, None).await;
    c.expect_closed().await;
    answers.push(answer);

    assert_eq!(error_code(&answers[0]), RelayError::Unavailable);
    assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
}

#[tokio::test]
async fn bad_signatures_are_unauthorized() {
    let addr = start(limits()).await;
    let key = RelayKey::generate();
    let id = HostId::from_relay_public(&key.public());

    // A host signing for someone else's key.
    let (mut client, nonce) = Client::open(addr, "/v1/host").await;
    client
        .send_json(&ClientMessage::AuthHost {
            relay_public: RelayKey::generate().public(),
            signature: key.sign(&auth_message(AuthRole::Host, &nonce, &id)),
        })
        .await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );

    // A host signing as a controller.
    let (mut client, nonce) = Client::open(addr, "/v1/host").await;
    client
        .send_json(&ClientMessage::AuthHost {
            relay_public: key.public(),
            signature: key.sign(&auth_message(AuthRole::Controller, &nonce, &id)),
        })
        .await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );

    // A controller with garbage for a signature.
    let mut host = Host::connect(addr, &key).await;
    let phone = RelayKey::generate();
    host.allow(vec![phone.public()], vec![]).await;
    let (mut client, _) = Client::open(addr, &format!("/v1/connect/{id}")).await;
    client
        .send_json(&ClientMessage::AuthController {
            relay_public: phone.public(),
            signature: [3; 64],
            pairing_token: None,
        })
        .await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );

    // A controller signing for another host.
    let (mut client, nonce) = Client::open(addr, &format!("/v1/connect/{id}")).await;
    let other = HostId::from_relay_public(&RelayKey::generate().public());
    client
        .send_json(&ClientMessage::AuthController {
            relay_public: phone.public(),
            signature: phone.sign(&auth_message(AuthRole::Controller, &nonce, &other)),
            pairing_token: None,
        })
        .await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );

    // Binary before auth.
    let (mut client, _) = Client::open(addr, &format!("/v1/connect/{id}")).await;
    client.send_binary(vec![1, 2, 3]).await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );

    // None of these reached the host.
    host.sync().await;
}

#[tokio::test]
async fn old_nonce_signature_is_refused() {
    let addr = start(limits()).await;
    let key = RelayKey::generate();
    let id = HostId::from_relay_public(&key.public());
    let (first, old_nonce) = Client::open(addr, "/v1/host").await;
    first.close().await;
    let replay = key.sign(&auth_message(AuthRole::Host, &old_nonce, &id));

    let (mut client, nonce) = Client::open(addr, "/v1/host").await;
    assert_ne!(nonce, old_nonce);
    client
        .send_json(&ClientMessage::AuthHost {
            relay_public: key.public(),
            signature: replay,
        })
        .await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );

    // The same for a controller.
    let mut host = Host::connect(addr, &key).await;
    let phone = RelayKey::generate();
    host.allow(vec![phone.public()], vec![]).await;
    let (first, old_nonce) = Client::open(addr, &format!("/v1/connect/{id}")).await;
    first.close().await;
    let (mut client, _) = Client::open(addr, &format!("/v1/connect/{id}")).await;
    client
        .send_json(&ClientMessage::AuthController {
            relay_public: phone.public(),
            signature: phone.sign(&auth_message(AuthRole::Controller, &old_nonce, &id)),
            pairing_token: None,
        })
        .await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );
}

#[tokio::test]
async fn frames_at_the_caps_pass() {
    let addr = start(limits()).await;
    let phone = RelayKey::generate();
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.allow(vec![phone.public()], vec![]).await;
    let mut controller = ready_controller(addr, &host.id, &phone).await;
    let channel = host.expect_opened(phone.public(), false).await;

    controller.send_binary(vec![5; MAX_CONTROLLER_FRAME]).await;
    let frame = host.client.recv_binary().await;
    assert_eq!(frame.len(), MAX_HOST_FRAME);
    assert_eq!(HostData::decode(&frame).unwrap().channel, channel);

    let largest = HostData {
        channel,
        message: vec![6; MAX_CONTROLLER_FRAME],
    };
    host.client.send_binary(largest.encode()).await;
    assert_eq!(controller.recv_binary().await, largest.message);
}

#[tokio::test]
async fn oversize_frames_close_each_endpoint() {
    let addr = start(limits()).await;
    let phone = RelayKey::generate();
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.allow(vec![phone.public()], vec![]).await;

    // Binary over the cap on /v1/connect.
    let mut controller = ready_controller(addr, &host.id, &phone).await;
    let channel = host.expect_opened(phone.public(), false).await;
    controller
        .send_binary(vec![0; MAX_CONTROLLER_FRAME + 1])
        .await;
    assert_eq!(
        error_code(&controller.expect_refused().await),
        RelayError::Protocol
    );
    host.expect_closed_channel(channel).await;

    // Text over the cap on /v1/connect.
    let mut controller = ready_controller(addr, &host.id, &phone).await;
    let channel = host.expect_opened(phone.public(), false).await;
    controller.send_text(oversize_text()).await;
    assert_eq!(
        error_code(&controller.expect_refused().await),
        RelayError::Protocol
    );
    host.expect_closed_channel(channel).await;

    // Text over the cap on /v1/host.
    let key = RelayKey::generate();
    let mut other = Host::connect(addr, &key).await;
    other.client.send_text(oversize_text()).await;
    assert_eq!(
        error_code(&other.client.expect_refused().await),
        RelayError::Protocol
    );

    // Binary over the cap on /v1/host.
    host.client.send_binary(vec![0; MAX_HOST_FRAME + 1]).await;
    assert_eq!(
        error_code(&host.client.expect_refused().await),
        RelayError::Protocol
    );
}

/// A JSON string one byte over the text cap.
fn oversize_text() -> String {
    format!("\"{}\"", "a".repeat(MAX_CONTROL - 1))
}

#[tokio::test]
async fn second_host_replaces_first() {
    let addr = start(limits()).await;
    let key = RelayKey::generate();
    let phone = RelayKey::generate();
    let mut first = Host::connect(addr, &key).await;
    first.allow(vec![phone.public()], vec![]).await;
    let mut old_controller = ready_controller(addr, &first.id, &phone).await;
    first.expect_opened(phone.public(), false).await;

    let mut second = Host::connect(addr, &key).await;
    first.client.expect_closed().await;
    old_controller.expect_closed().await;

    // The new socket starts with no allow-list until it sends one.
    let (mut refused, answer) = controller(addr, &second.id, &phone, None).await;
    assert_eq!(error_code(&answer), RelayError::Unavailable);
    refused.expect_closed().await;

    second.allow(vec![phone.public()], vec![]).await;
    let mut controller = ready_controller(addr, &second.id, &phone).await;
    let channel = second.expect_opened(phone.public(), false).await;
    controller.send_binary(vec![1, 2, 3]).await;
    assert_eq!(
        HostData::decode(&second.client.recv_binary().await).unwrap(),
        HostData {
            channel,
            message: vec![1, 2, 3]
        }
    );
}

#[tokio::test]
async fn channels_are_cleaned_up() {
    let addr = start(relay::config::Limits {
        max_channels_per_host: 2,
        ..limits()
    })
    .await;
    let phone = RelayKey::generate();
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.allow(vec![phone.public()], vec![]).await;

    let first = ready_controller(addr, &host.id, &phone).await;
    let one = host.expect_opened(phone.public(), false).await;
    let mut second = ready_controller(addr, &host.id, &phone).await;
    let two = host.expect_opened(phone.public(), false).await;
    assert_ne!(one, two);

    // The host is full.
    let (mut third, answer) = controller(addr, &host.id, &phone, None).await;
    assert_eq!(error_code(&answer), RelayError::RateLimited);
    third.expect_closed().await;

    // A controller leaving frees its channel and tells the host.
    first.close().await;
    host.expect_closed_channel(one).await;
    let mut third = ready_controller(addr, &host.id, &phone).await;
    let three = host.expect_opened(phone.public(), false).await;
    assert_ne!(three, two);

    // The host closing a channel closes its controller.
    host.client
        .send_json(&ClientMessage::Close { channel: two })
        .await;
    second.expect_closed().await;
    host.expect_closed_channel(two).await;

    // Frames for a channel that has closed go nowhere.
    let stale = HostData {
        channel: two,
        message: vec![9],
    };
    host.client.send_binary(stale.encode()).await;
    host.sync().await;

    // The host leaving closes the rest.
    host.client.close().await;
    third.expect_closed().await;
}

#[tokio::test]
async fn unknown_client_messages_are_ignored() {
    let addr = start(limits()).await;
    let phone = RelayKey::generate();
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.client.send_text(r#"{"type":"stats"}"#.into()).await;
    host.allow(vec![phone.public()], vec![]).await;

    let mut controller = ready_controller(addr, &host.id, &phone).await;
    let channel = host.expect_opened(phone.public(), false).await;
    controller.send_text(r#"{"type":"stats"}"#.into()).await;
    controller.send_binary(vec![4]).await;
    assert_eq!(
        HostData::decode(&host.client.recv_binary().await).unwrap(),
        HostData {
            channel,
            message: vec![4]
        }
    );

    // A host message on the controller endpoint is out of place.
    controller
        .send_json(&ClientMessage::Close { channel })
        .await;
    assert_eq!(
        error_code(&controller.expect_refused().await),
        RelayError::Protocol
    );
    host.expect_closed_channel(channel).await;
}

#[tokio::test]
async fn push_is_unavailable() {
    let addr = start(limits()).await;
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.client
        .send_json(&ClientMessage::Push {
            id: 7,
            apns_token: "abcd".into(),
            sealed: vec![1, 2, 3],
            collapse_id: None,
        })
        .await;
    assert_eq!(
        host.client.recv_control().await,
        RelayMessage::PushResult {
            id: 7,
            ok: false,
            reason: Some("push_unavailable".into())
        }
    );
}

#[tokio::test]
async fn too_many_hosts_are_rate_limited() {
    let addr = start(relay::config::Limits {
        max_hosts: 1,
        ..limits()
    })
    .await;
    let key = RelayKey::generate();
    let _first = Host::connect(addr, &key).await;

    let other = RelayKey::generate();
    let id = HostId::from_relay_public(&other.public());
    let (mut client, nonce) = Client::open(addr, "/v1/host").await;
    client
        .send_json(&ClientMessage::AuthHost {
            relay_public: other.public(),
            signature: other.sign(&auth_message(AuthRole::Host, &nonce, &id)),
        })
        .await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::RateLimited
    );

    // The same host reconnecting replaces itself rather than counting twice.
    Host::connect(addr, &key).await;
}

#[tokio::test]
async fn connects_per_ip_are_limited() {
    let addr = start(relay::config::Limits {
        connects_per_ip_minute: 2,
        ..limits()
    })
    .await;
    let _a = Client::open(addr, "/v1/host").await;
    let _b = Client::open(addr, "/v1/connect/abc").await;
    match tokio_tungstenite::connect_async(format!("ws://{addr}/v1/host")).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status(), 429);
        }
        other => panic!("expected 429, got {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn silent_sockets_are_closed() {
    let addr = start(relay::config::Limits {
        auth_timeout_secs: 1,
        ..limits()
    })
    .await;
    let (mut client, _) = Client::open(addr, "/v1/host").await;
    assert_eq!(
        error_code(&client.expect_refused().await),
        RelayError::Unauthorized
    );
}

/// Frames enough to fill a socket's queue and the loopback buffers behind
/// it several times over.
const FLOOD: usize = 1000;

#[tokio::test]
async fn a_controller_that_stops_reading_frees_its_channel() {
    let addr = start(relay::config::Limits {
        max_channels_per_host: 1,
        write_timeout_secs: 1,
        ..limits()
    })
    .await;
    let phone = RelayKey::generate();
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.allow(vec![phone.public()], vec![]).await;
    let _stalled = ready_controller(addr, &host.id, &phone).await;
    let channel = host.expect_opened(phone.public(), false).await;

    // The controller never reads; the host streams to it regardless.
    let frame = HostData {
        channel,
        message: vec![0; MAX_CONTROLLER_FRAME],
    }
    .encode();
    for _ in 0..FLOOD {
        host.client.send_binary(frame.clone()).await;
    }
    host.expect_closed_channel(channel).await;

    // Its slot is free again, and the host is still up.
    let _next = ready_controller(addr, &host.id, &phone).await;
    host.expect_opened(phone.public(), false).await;
}

#[tokio::test]
async fn a_controller_burst_waits_for_its_host() {
    let addr = start(relay::config::Limits {
        write_timeout_secs: 5,
        ..limits()
    })
    .await;
    let phone = RelayKey::generate();
    let mut host = Host::connect(addr, &RelayKey::generate()).await;
    host.allow(vec![phone.public()], vec![]).await;
    let mut controller = ready_controller(addr, &host.id, &phone).await;
    let channel = host.expect_opened(phone.public(), false).await;

    // More than the host's queue holds, sent faster than the host reads.
    let burst = tokio::spawn(async move {
        for i in 0..FLOOD {
            controller.send_binary(vec![(i % 251) as u8; 60_000]).await;
        }
        controller
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    for i in 0..FLOOD {
        let data = HostData::decode(&host.client.recv_binary().await).unwrap();
        assert_eq!(data.channel, channel);
        assert_eq!(data.message[0], (i % 251) as u8);
    }
    let _controller = burst.await.unwrap();
    host.sync().await;
}

#[tokio::test]
async fn healthcheck_passes_against_a_running_relay() {
    let addr = start(limits()).await;
    tokio::task::spawn_blocking(move || relay::healthcheck(addr))
        .await
        .unwrap()
        .unwrap();
    // An unspecified bind address is reached on loopback.
    let any = format!("0.0.0.0:{}", addr.port()).parse().unwrap();
    tokio::task::spawn_blocking(move || relay::healthcheck(any))
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn healthcheck_fails_on_an_unhealthy_answer() {
    // The listener stays bound, so no other test's relay can take its port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 1024];
        let _ = stream.read(&mut request).unwrap();
        stream
            .write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n")
            .unwrap();
    });
    let error = relay::healthcheck(addr).unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");
    server.join().unwrap();
}
