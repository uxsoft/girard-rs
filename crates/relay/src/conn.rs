//! One WebSocket, either endpoint: its bounded outbound queue, the signal
//! that closes it, frame caps, pings, and the challenge every client answers
//! first.

use std::{sync::Arc, time::Duration};

use axum::{
    body::Bytes,
    extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, close_code},
};
use futures::{
    SinkExt as _, StreamExt as _,
    stream::{SplitSink, SplitStream},
};
use remote_protocol::{
    HostId,
    keys::verify,
    relay::{AuthRole, ClientMessage, MAX_CONTROL, RelayError, RelayMessage, auth_message},
};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, MissedTickBehavior},
};

use crate::config::Limits;

/// Messages queued for one socket before it counts as too slow and is
/// dropped, rather than buffering without bound.
pub const SEND_QUEUE: usize = 256;

/// How other sockets reach this one: queue a message, or close it.
#[derive(Clone)]
pub struct Conn {
    tx: mpsc::Sender<Message>,
    close: Arc<watch::Sender<Option<CloseFrame>>>,
}

impl Conn {
    /// Queues `message`; false when the socket is gone or too slow, in which
    /// case a slow socket is closed.
    pub fn send(&self, message: Message) -> bool {
        match self.tx.try_send(message) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.close(close_code::POLICY, "too slow");
                false
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    pub fn send_control(&self, message: &RelayMessage) -> bool {
        self.send(Message::text(to_json(message)))
    }

    /// Closes the socket with `code` and `reason`. The first close wins.
    pub fn close(&self, code: u16, reason: &'static str) {
        self.close.send_if_modified(|frame| {
            if frame.is_some() {
                return false;
            }
            *frame = Some(CloseFrame {
                code,
                reason: Utf8Bytes::from_static(reason),
            });
            true
        });
    }
}

/// A frame the endpoint has to handle; pings, pongs and queued messages are
/// dealt with inside [`Socket::next`].
pub enum Event {
    Text(Utf8Bytes),
    Binary(Bytes),
}

/// The socket has ended; nothing more is read or written.
#[derive(Debug)]
pub struct Ended;

pub struct Socket {
    sink: SplitSink<WebSocket, Message>,
    stream: SplitStream<WebSocket>,
    rx: mpsc::Receiver<Message>,
    closing: watch::Receiver<Option<CloseFrame>>,
    ping: tokio::time::Interval,
    last_seen: Instant,
    idle: Duration,
    max_binary: usize,
}

impl Socket {
    pub fn new(ws: WebSocket, limits: &Limits, max_binary: usize) -> (Self, Conn) {
        let (sink, stream) = ws.split();
        let (tx, rx) = mpsc::channel(SEND_QUEUE);
        let (close, closing) = watch::channel(None);
        let period = Duration::from_secs(limits.ping_interval_secs);
        let mut ping = tokio::time::interval_at(Instant::now() + period, period);
        ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let socket = Self {
            sink,
            stream,
            rx,
            closing,
            ping,
            last_seen: Instant::now(),
            idle: Duration::from_secs(limits.idle_timeout_secs),
            max_binary,
        };
        let conn = Conn {
            tx,
            close: Arc::new(close),
        };
        (socket, conn)
    }

    /// The next text or binary frame from the client, writing queued
    /// messages and pings meanwhile. A frame over its cap is answered with
    /// a `protocol` error, and the socket ends.
    pub async fn next(&mut self) -> Result<Event, Ended> {
        loop {
            tokio::select! {
                biased;
                Ok(()) = self.closing.changed() => {
                    let frame = self.closing.borrow().clone();
                    let _ = self.sink.send(Message::Close(frame)).await;
                    return Err(Ended);
                }
                Some(message) = self.rx.recv() => {
                    self.sink.send(message).await.map_err(|_| Ended)?;
                }
                _ = self.ping.tick() => {
                    self.sink.send(Message::Ping(Bytes::new())).await.map_err(|_| Ended)?;
                }
                () = tokio::time::sleep_until(self.last_seen + self.idle) => {
                    tracing::debug!("closing an idle socket");
                    let _ = self.sink.send(Message::Close(None)).await;
                    return Err(Ended);
                }
                frame = self.stream.next() => {
                    self.last_seen = Instant::now();
                    match frame {
                        Some(Ok(Message::Text(text))) => {
                            if text.len() > MAX_CONTROL {
                                return self.refuse(RelayError::Protocol).await;
                            }
                            return Ok(Event::Text(text));
                        }
                        Some(Ok(Message::Binary(data))) => {
                            if data.len() > self.max_binary {
                                return self.refuse(RelayError::Protocol).await;
                            }
                            return Ok(Event::Binary(data));
                        }
                        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                        Some(Ok(Message::Close(_)) | Err(_)) | None => return Err(Ended),
                    }
                }
            }
        }
    }

    /// Sends `message` now, ahead of anything queued.
    pub async fn send(&mut self, message: &RelayMessage) -> Result<(), Ended> {
        self.sink
            .send(Message::text(to_json(message)))
            .await
            .map_err(|_| Ended)
    }

    /// Sends `Error { code }` and closes the socket.
    pub async fn refuse<T>(&mut self, code: RelayError) -> Result<T, Ended> {
        let _ = self
            .send(&RelayMessage::Error {
                code,
                message: error_text(code).into(),
            })
            .await;
        let _ = self
            .sink
            .send(Message::Close(Some(CloseFrame {
                code: match code {
                    RelayError::Protocol => close_code::PROTOCOL,
                    _ => close_code::POLICY,
                },
                reason: Utf8Bytes::from_static(error_text(code)),
            })))
            .await;
        Err(Ended)
    }

    /// Sends the challenge and waits for a valid auth message. It returns
    /// the client's relay public key and, for a controller, its pairing
    /// token. A bad signature, the wrong message, or no answer in time is
    /// refused as `unauthorized`.
    pub async fn authenticate(
        &mut self,
        role: AuthRole,
        host: Option<&HostId>,
        timeout: Duration,
    ) -> Result<(HostId, [u8; 32], Option<[u8; 32]>), Ended> {
        let mut nonce = [0; 32];
        getrandom::fill(&mut nonce).expect("the OS random source is available");
        self.send(&RelayMessage::Challenge {
            nonce,
            relay: crate::VERSION.into(),
        })
        .await?;
        let deadline = Instant::now() + timeout;
        loop {
            let event = match tokio::time::timeout_at(deadline, self.next()).await {
                Ok(event) => event?,
                Err(_) => return self.refuse(RelayError::Unauthorized).await,
            };
            let Event::Text(text) = event else {
                return self.refuse(RelayError::Unauthorized).await;
            };
            let message = serde_json::from_str::<ClientMessage>(&text);
            let (relay_public, signature, token, host) = match (role, message, host) {
                (_, Ok(ClientMessage::Unknown), _) => continue,
                (
                    AuthRole::Host,
                    Ok(ClientMessage::AuthHost {
                        relay_public,
                        signature,
                    }),
                    _,
                ) => (
                    relay_public,
                    signature,
                    None,
                    HostId::from_relay_public(&relay_public),
                ),
                (
                    AuthRole::Controller,
                    Ok(ClientMessage::AuthController {
                        relay_public,
                        signature,
                        pairing_token,
                    }),
                    Some(host),
                ) => (relay_public, signature, pairing_token, host.clone()),
                _ => return self.refuse(RelayError::Unauthorized).await,
            };
            let message = auth_message(role, &nonce, &host);
            if verify(&relay_public, &message, &signature).is_err() {
                return self.refuse(RelayError::Unauthorized).await;
            }
            return Ok((host, relay_public, token));
        }
    }
}

pub fn to_json(message: &RelayMessage) -> String {
    serde_json::to_string(message).expect("relay messages serialize")
}

/// One fixed text per code, so refusals for different reasons under the
/// same code read the same.
fn error_text(code: RelayError) -> &'static str {
    match code {
        RelayError::Unavailable => "host unavailable",
        RelayError::Unauthorized => "unauthorized",
        RelayError::RateLimited => "rate limited",
        RelayError::Protocol => "protocol error",
        RelayError::PushUnavailable => "push unavailable",
        RelayError::Unknown => "error",
    }
}
