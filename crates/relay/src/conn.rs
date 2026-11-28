//! One WebSocket, either endpoint: its bounded outbound queue, the signal
//! that closes it, frame caps, pings, and the challenge every client answers
//! first.

use std::{pin::Pin, sync::Arc, time::Duration};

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
    time::{Instant, MissedTickBehavior, Sleep},
};

use crate::config::Limits;

/// Messages queued for one socket. A sender waits while the queue is full,
/// which slows whoever feeds it, rather than buffering without bound.
pub const SEND_QUEUE: usize = 256;

/// How other sockets reach this one: queue a message, or close it.
#[derive(Clone)]
pub struct Conn {
    tx: mpsc::Sender<Message>,
    close: Arc<watch::Sender<Option<CloseFrame>>>,
    /// `Limits::write_timeout_secs`: how long a socket may take to accept a
    /// frame, into its queue or onto the network, before it is dropped.
    write_timeout: Duration,
}

impl Conn {
    /// Queues `message`, waiting up to the write timeout for room. False
    /// when the socket is gone, or too slow, in which case it is closed.
    pub async fn send(&self, message: Message) -> bool {
        match self.tx.send_timeout(message, self.write_timeout).await {
            Ok(()) => true,
            Err(mpsc::error::SendTimeoutError::Timeout(_)) => {
                self.close(close_code::POLICY, "too slow");
                false
            }
            Err(mpsc::error::SendTimeoutError::Closed(_)) => false,
        }
    }

    pub async fn send_control(&self, message: &RelayMessage) -> bool {
        self.send(Message::text(to_json(message))).await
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
    /// Fires once the client has been silent for `idle`; reset on each frame.
    idle_timer: Pin<Box<Sleep>>,
    idle: Duration,
    write_timeout: Duration,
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
        let idle = Duration::from_secs(limits.idle_timeout_secs);
        let write_timeout = Duration::from_secs(limits.write_timeout_secs);
        let socket = Self {
            sink,
            stream,
            rx,
            closing,
            ping,
            idle_timer: Box::pin(tokio::time::sleep(idle)),
            idle,
            write_timeout,
            max_binary,
        };
        let conn = Conn {
            tx,
            close: Arc::new(close),
            write_timeout,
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
                    let _ = self.write(Message::Close(frame)).await;
                    return Err(Ended);
                }
                Some(message) = self.rx.recv() => self.write(message).await?,
                _ = self.ping.tick() => self.write(Message::Ping(Bytes::new())).await?,
                () = self.idle_timer.as_mut() => {
                    tracing::debug!("closing an idle socket");
                    let _ = self.write(Message::Close(None)).await;
                    return Err(Ended);
                }
                frame = self.stream.next() => {
                    self.idle_timer.as_mut().reset(Instant::now() + self.idle);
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

    /// Writes one frame to the network. A client that stops reading can't
    /// hold the socket open: the write gives up after the write timeout, or
    /// as soon as the socket is told to close.
    async fn write(&mut self, message: Message) -> Result<(), Ended> {
        let close = matches!(message, Message::Close(_));
        tokio::select! {
            sent = tokio::time::timeout(self.write_timeout, self.sink.send(message)) => {
                match sent {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(_)) => Err(Ended),
                    Err(_) => {
                        tracing::debug!("dropping a socket that stopped reading");
                        Err(Ended)
                    }
                }
            }
            Ok(()) = self.closing.changed(), if !close => Err(Ended),
        }
    }

    /// Sends `message` now, ahead of anything queued.
    pub async fn send(&mut self, message: &RelayMessage) -> Result<(), Ended> {
        self.write(Message::text(to_json(message))).await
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
            .write(Message::Close(Some(CloseFrame {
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
