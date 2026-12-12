//! A relay on a loopback port, and WebSocket clients that speak to it as a
//! host or a controller would.
//!
//! Each test binary uses only some of it.
#![allow(dead_code)]

use std::{net::SocketAddr, time::Duration};

use futures::{SinkExt as _, StreamExt as _};
use relay::{
    RelayConfig,
    config::{ApnsMode, Limits, TrustProxy},
};
use remote_protocol::{
    HostId, RelayKey,
    relay::{AuthRole, ClientMessage, PendingPairing, RelayMessage, auth_message},
};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message};

const WAIT: Duration = Duration::from_secs(5);

/// Limits for tests: the defaults, without the per-IP limit getting in the
/// way of the many sockets one test opens, or the push limit in the way of
/// [`Host::sync`].
pub fn limits() -> Limits {
    Limits {
        connects_per_ip_minute: 10_000,
        pushes_per_host_minute: 10_000,
        ..Limits::default()
    }
}

/// A relay on `127.0.0.1:0` without push.
pub fn config(limits: Limits) -> RelayConfig {
    RelayConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        apns: ApnsMode::Off,
        limits,
        trust_proxy: TrustProxy::Off,
        push_secret: None,
    }
}

/// Starts a relay on `127.0.0.1:0`.
pub async fn start(limits: Limits) -> SocketAddr {
    start_with(config(limits)).await
}

pub async fn start_with(config: RelayConfig) -> SocketAddr {
    let listener = TcpListener::bind(config.bind).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = relay::router(&config)
        .unwrap()
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub struct Client {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl Client {
    /// Connects to `path` and reads the relay's challenge.
    pub async fn open(addr: SocketAddr, path: &str) -> (Self, [u8; 32]) {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}{path}"))
            .await
            .unwrap();
        let mut client = Self { ws };
        let RelayMessage::Challenge { nonce, .. } = client.recv_control().await else {
            panic!("expected a challenge");
        };
        (client, nonce)
    }

    /// The next text or binary frame; pings and pongs are skipped.
    pub async fn recv(&mut self) -> Message {
        loop {
            let message = tokio::time::timeout(WAIT, self.ws.next())
                .await
                .expect("a frame in time")
                .expect("the socket is open")
                .expect("a frame");
            match message {
                Message::Ping(_) | Message::Pong(_) => {}
                other => return other,
            }
        }
    }

    pub async fn recv_text(&mut self) -> String {
        match self.recv().await {
            Message::Text(text) => text.to_string(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    pub async fn recv_control(&mut self) -> RelayMessage {
        serde_json::from_str(&self.recv_text().await).unwrap()
    }

    pub async fn recv_binary(&mut self) -> Vec<u8> {
        match self.recv().await {
            Message::Binary(data) => data.to_vec(),
            other => panic!("expected binary, got {other:?}"),
        }
    }

    pub async fn send_json(&mut self, message: &ClientMessage) {
        self.send_text(serde_json::to_string(message).unwrap())
            .await;
    }

    pub async fn send_text(&mut self, text: String) {
        self.ws.send(Message::text(text)).await.unwrap();
    }

    pub async fn send_binary(&mut self, data: Vec<u8>) {
        self.ws.send(Message::binary(data)).await.unwrap();
    }

    /// Waits for the relay to close the socket, refusing any data first.
    pub async fn expect_closed(&mut self) {
        loop {
            match tokio::time::timeout(WAIT, self.ws.next())
                .await
                .expect("the socket closes in time")
            {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(other)) => panic!("expected a close, got {other:?}"),
            }
        }
    }

    /// Expects `Error { code }` and then the close.
    pub async fn expect_refused(&mut self) -> String {
        let text = self.recv_text().await;
        assert!(
            matches!(
                serde_json::from_str(&text).unwrap(),
                RelayMessage::Error { .. }
            ),
            "expected an error, got {text}"
        );
        self.expect_closed().await;
        text
    }

    pub async fn close(mut self) {
        let _ = self.ws.close(None).await;
    }
}

pub fn error_code(text: &str) -> remote_protocol::relay::RelayError {
    match serde_json::from_str(text).unwrap() {
        RelayMessage::Error { code, .. } => code,
        other => panic!("expected an error, got {other:?}"),
    }
}

/// A host socket that has authenticated (and got `Ready`).
pub struct Host {
    pub client: Client,
    pub id: HostId,
}

impl Host {
    pub async fn connect(addr: SocketAddr, key: &RelayKey) -> Self {
        let id = HostId::from_relay_public(&key.public());
        let (mut client, nonce) = Client::open(addr, "/v1/host").await;
        client
            .send_json(&ClientMessage::AuthHost {
                relay_public: key.public(),
                signature: key.sign(&auth_message(AuthRole::Host, &nonce, &id)),
            })
            .await;
        assert_eq!(client.recv_control().await, RelayMessage::Ready);
        Self { client, id }
    }

    /// Sends `Allow` and waits until the relay has applied it.
    pub async fn allow(&mut self, devices: Vec<[u8; 32]>, pairing: Vec<PendingPairing>) {
        self.client
            .send_json(&ClientMessage::Allow { devices, pairing })
            .await;
        self.sync().await;
    }

    /// A round trip through the relay's host loop: everything sent before
    /// it has been handled once it returns.
    pub async fn sync(&mut self) {
        self.client
            .send_json(&ClientMessage::Push {
                id: 999,
                apns_token: "00".into(),
                sealed: vec![],
                collapse_id: None,
            })
            .await;
        match self.client.recv_control().await {
            RelayMessage::PushResult { id: 999, .. } => {}
            other => panic!("expected the push result, got {other:?}"),
        }
    }

    /// Expects `Opened` and returns its channel.
    pub async fn expect_opened(&mut self, relay_public: [u8; 32], pairing: bool) -> u32 {
        match self.client.recv_control().await {
            RelayMessage::Opened { channel, peer } => {
                assert_eq!(peer.relay_public, relay_public);
                assert_eq!(peer.pairing, pairing);
                channel
            }
            other => panic!("expected opened, got {other:?}"),
        }
    }

    pub async fn expect_closed_channel(&mut self, channel: u32) {
        assert_eq!(
            self.client.recv_control().await,
            RelayMessage::Closed { channel }
        );
    }
}

/// Connects a controller to `host` and signs the challenge. The returned
/// text is the relay's answer: `Ready`, or an error.
pub async fn controller(
    addr: SocketAddr,
    host: &HostId,
    key: &RelayKey,
    pairing_token: Option<[u8; 32]>,
) -> (Client, String) {
    let (mut client, nonce) = Client::open(addr, &format!("/v1/connect/{host}")).await;
    client
        .send_json(&ClientMessage::AuthController {
            relay_public: key.public(),
            signature: key.sign(&auth_message(AuthRole::Controller, &nonce, host)),
            pairing_token,
        })
        .await;
    let answer = client.recv_text().await;
    (client, answer)
}

/// A controller that must get through.
pub async fn ready_controller(addr: SocketAddr, host: &HostId, key: &RelayKey) -> Client {
    let (client, answer) = controller(addr, host, key, None).await;
    assert_eq!(
        serde_json::from_str::<RelayMessage>(&answer).unwrap(),
        RelayMessage::Ready
    );
    client
}
