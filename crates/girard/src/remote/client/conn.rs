//! The sockets to the relay: [`pair`] for a pasted link, and [`run`], one
//! session per paired computer that reconnects with backoff. Both drive a
//! [`ClientCore`] on the shared runtime.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use futures::{SinkExt as _, StreamExt as _};
use remote_protocol::{
    HostId,
    pairing::PairingOffer,
    relay::{RelayError, RelayMessage},
    rpc::{self, Call, ErrorCode, PeerInfo, Role},
};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::core::{ClientCore, ClientEvent, Out, Purpose, connect_url};
use super::hosts::PairedHost;
use super::keys::ControllerKeys;
use crate::remote::RemoteResult;
use crate::remote::host::{backoff, unix_now};

/// From the UI to a computer's socket task.
pub enum Command {
    Request {
        call: Call,
        reply: oneshot::Sender<RemoteResult>,
    },
    /// Stop waiting and connect now.
    Reconnect,
    Shutdown,
}

/// A computer's connection, as the sidebar shows it.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnStatus {
    Connecting,
    Online,
    /// Lost, or never reached; the next attempt is at `retry_at`.
    Waiting {
        retry_at: Instant,
        /// The relay said it isn't there (asleep, paused, or it removed
        /// this computer), rather than the network failing.
        unreachable: bool,
        why: String,
    },
}

/// From a computer's socket task to the UI.
#[derive(Clone, Debug, PartialEq)]
pub enum ConnEvent {
    Status(ConnStatus),
    Welcome { role: Role, host: PeerInfo },
    Event(rpc::Event),
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a request waits for its answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

fn jitter() -> f64 {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b) as f64 / u32::MAX as f64
}

fn frame_out(out: Out) -> Option<Message> {
    match out {
        Out::Control(control) => serde_json::to_string(&control).ok().map(Message::text),
        Out::Frame(bytes) => Some(Message::binary(bytes)),
        Out::Event(_) => None,
    }
}

fn refusal(code: RelayError, message: &str) -> (bool, String) {
    match code {
        RelayError::Unavailable => (true, "It isn't reachable.".into()),
        RelayError::Unauthorized => (true, "The relay didn't accept this computer's key.".into()),
        RelayError::RateLimited => (false, "The relay is busy.".into()),
        _ if message.is_empty() => (false, "The relay refused the connection.".into()),
        _ => (false, message.to_string()),
    }
}

/// How a pairing went, for the dialog.
#[derive(Clone, Debug, PartialEq)]
pub enum PairEvent {
    /// Connected: the code to compare on the other computer.
    Code(String),
}

/// Pairs with the computer that made `offer`, introducing this one as
/// `device_name`. Sends the code on `events` once the handshake is done,
/// then waits for the other computer's answer.
pub async fn pair(
    keys: ControllerKeys,
    offer: PairingOffer,
    device_name: String,
    events: mpsc::UnboundedSender<PairEvent>,
) -> Result<PairedHost, String> {
    let url = connect_url(&offer.relay, offer.host.as_str());
    let (ws, _) = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(url))
        .await
        .map_err(|_| "The relay didn't answer.".to_string())?
        .map_err(|e| crate::remote::host::friendly(&format!("{e}")))?;
    let (mut sink, mut stream) = ws.split();
    let mut core = ClientCore::new(
        keys,
        offer.host.clone(),
        Purpose::Pair {
            offer: offer.clone(),
            device_name: device_name.clone(),
        },
        device_name,
    );
    loop {
        let outs = match stream.next().await {
            Some(Ok(Message::Text(text))) => match serde_json::from_str::<RelayMessage>(&text) {
                Ok(message) => core.on_relay(message),
                Err(_) => Vec::new(),
            },
            Some(Ok(Message::Binary(bytes))) => core.on_frame(&bytes),
            Some(Ok(Message::Close(_))) | None => {
                return Err(
                    "The other computer ended the pairing. Make a new link there to \
                            try again."
                        .into(),
                );
            }
            Some(Ok(_)) => Vec::new(),
            Some(Err(err)) => return Err(crate::remote::host::friendly(&format!("{err}"))),
        };
        for out in outs {
            match out {
                Out::Event(ClientEvent::Code(code)) => {
                    let _ = events.send(PairEvent::Code(code));
                }
                Out::Event(ClientEvent::Paired { role, host }) => {
                    let _ = sink.close().await;
                    return Ok(PairedHost {
                        host_id: offer.host.0.clone(),
                        name: host.name,
                        platform: host.platform,
                        version: host.version,
                        relay_url: offer.relay.clone(),
                        host_noise: offer.host_noise,
                        host_relay: offer.host_relay,
                        role,
                        paired_at: unix_now(),
                        last_seen: Some(unix_now()),
                    });
                }
                Out::Event(ClientEvent::Rejected(_)) => {
                    return Err("The other computer declined. Make a new link there to try \
                                again."
                        .into());
                }
                Out::Event(ClientEvent::Refused { code, .. }) => {
                    return Err(match code {
                        RelayError::Unavailable => "The link was already used or the other \
                                                    computer stopped offering it. Make a new \
                                                    one there."
                            .into(),
                        code => refusal(code, "").1,
                    });
                }
                Out::Event(ClientEvent::Broken(_)) => {
                    return Err("The link doesn't match the other computer. Copy it again.".into());
                }
                Out::Event(_) => {}
                out => {
                    if let Some(message) = frame_out(out)
                        && let Err(err) = sink.send(message).await
                    {
                        return Err(crate::remote::host::friendly(&format!("{err}")));
                    }
                }
            }
        }
    }
}

/// How one connection ended.
enum Served {
    Shutdown,
    Lost { unreachable: bool, why: String },
}

/// Keeps a session with `host` open until [`Command::Shutdown`] or the UI
/// goes away, reconnecting with backoff.
pub async fn run(
    keys: ControllerKeys,
    host: PairedHost,
    name: String,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<ConnEvent>,
) {
    let url = connect_url(&host.relay_url, &host.host_id);
    let mut attempt = 0u32;
    loop {
        if events
            .send(ConnEvent::Status(ConnStatus::Connecting))
            .is_err()
        {
            return;
        }
        let connect = tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio_tungstenite::connect_async(url.as_str()),
        );
        tokio::pin!(connect);
        let connected = loop {
            tokio::select! {
                connected = &mut connect => break connected,
                command = commands.recv() => match command {
                    Some(Command::Shutdown) | None => return,
                    Some(Command::Request { reply, .. }) => {
                        let _ = reply.send(Err(not_connected()));
                    }
                    Some(Command::Reconnect) => {}
                },
            }
        };
        let (unreachable, why) = match connected {
            Ok(Ok((ws, _))) => {
                let (sink, stream) = ws.split();
                let core = ClientCore::new(
                    keys.clone(),
                    HostId(host.host_id.clone()),
                    Purpose::Session {
                        host_noise: host.host_noise,
                    },
                    name.clone(),
                );
                match serve(core, stream, sink, &mut commands, &events, &mut attempt).await {
                    Served::Shutdown => return,
                    Served::Lost { unreachable, why } => (unreachable, why),
                }
            }
            Ok(Err(err)) => (false, crate::remote::host::friendly(&format!("{err}"))),
            Err(_) => (false, "The relay didn't answer.".to_string()),
        };
        tracing::info!("remote: connection to {} lost: {why}", host.host_id);
        let wait = backoff(attempt, jitter());
        attempt = attempt.saturating_add(1);
        let status = ConnStatus::Waiting {
            retry_at: Instant::now() + wait,
            unreachable,
            why,
        };
        if events.send(ConnEvent::Status(status)).is_err() {
            return;
        }
        let sleep = tokio::time::sleep(wait);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                _ = &mut sleep => break,
                command = commands.recv() => match command {
                    Some(Command::Shutdown) | None => return,
                    Some(Command::Request { reply, .. }) => {
                        let _ = reply.send(Err(not_connected()));
                    }
                    Some(Command::Reconnect) => {
                        attempt = 0;
                        break;
                    }
                },
            }
        }
    }
}

fn not_connected() -> (ErrorCode, String) {
    (
        ErrorCode::Unavailable,
        "Not connected to that computer.".into(),
    )
}

async fn serve<S, K, E>(
    mut core: ClientCore,
    mut stream: S,
    mut sink: K,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    events: &mpsc::UnboundedSender<ConnEvent>,
    attempt: &mut u32,
) -> Served
where
    S: futures::Stream<Item = Result<Message, E>> + Unpin,
    K: futures::Sink<Message> + Unpin,
    K::Error: std::fmt::Display,
    E: std::fmt::Display,
{
    // Requests waiting for their answer, with when to stop waiting.
    let mut pending: HashMap<u64, (oneshot::Sender<RemoteResult>, Instant)> = HashMap::new();
    let mut refused: Option<(bool, String)> = None;
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    let lost = |pending: &mut HashMap<u64, (oneshot::Sender<RemoteResult>, Instant)>,
                refused: Option<(bool, String)>,
                why: String| {
        for (_, (reply, _)) in pending.drain() {
            let _ = reply.send(Err(not_connected()));
        }
        let (unreachable, why) = refused.unwrap_or((false, why));
        Served::Lost { unreachable, why }
    };
    loop {
        let outs = tokio::select! {
            frame = stream.next() => match frame {
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<RelayMessage>(&text) {
                    Ok(message) => core.on_relay(message),
                    Err(_) => Vec::new(),
                },
                Some(Ok(Message::Binary(bytes))) => core.on_frame(&bytes),
                Some(Ok(Message::Close(_))) | None => {
                    return lost(&mut pending, refused, "The connection closed.".into());
                }
                Some(Ok(_)) => Vec::new(),
                Some(Err(err)) => return lost(&mut pending, refused, format!("{err}")),
            },
            command = commands.recv() => match command {
                Some(Command::Shutdown) | None => {
                    let _ = sink.close().await;
                    return Served::Shutdown;
                }
                Some(Command::Request { call, reply }) => match core.request(call) {
                    Ok((id, outs)) => {
                        pending.insert(id, (reply, Instant::now() + REQUEST_TIMEOUT));
                        outs
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                        Vec::new()
                    }
                },
                Some(Command::Reconnect) => Vec::new(),
            },
            _ = ticker.tick() => {
                // An answer that never came (too large to read, or lost)
                // doesn't leave its caller waiting.
                let now = Instant::now();
                let late: Vec<u64> = pending
                    .iter()
                    .filter(|(_, (_, deadline))| *deadline <= now)
                    .map(|(id, _)| *id)
                    .collect();
                for id in late {
                    if let Some((reply, _)) = pending.remove(&id) {
                        let _ = reply.send(Err((
                            ErrorCode::Unavailable,
                            "The other computer didn't answer in time.".into(),
                        )));
                    }
                }
                Vec::new()
            }
        };
        for out in outs {
            match out {
                Out::Event(ClientEvent::Welcome { role, host }) => {
                    *attempt = 0;
                    let _ = events.send(ConnEvent::Status(ConnStatus::Online));
                    let _ = events.send(ConnEvent::Welcome { role, host });
                }
                Out::Event(ClientEvent::Response(response)) => {
                    if let Some((reply, _)) = pending.remove(&response.id) {
                        let result = match (response.ok, response.error) {
                            (Some(ok), _) => Ok(ok),
                            (None, Some(error)) => Err((error.code, error.message)),
                            (None, None) => Ok(rpc::Reply::Done),
                        };
                        let _ = reply.send(result);
                    }
                }
                Out::Event(ClientEvent::Event(event)) => {
                    let _ = events.send(ConnEvent::Event(event));
                }
                Out::Event(ClientEvent::Refused { code, message }) => {
                    refused = Some(refusal(code, &message));
                }
                Out::Event(ClientEvent::Broken(why)) => {
                    let _ = sink.close().await;
                    // A failed `KK` is what a computer that removed this
                    // one looks like.
                    return lost(&mut pending, Some((true, why.clone())), why);
                }
                Out::Event(_) => {}
                out => {
                    if let Some(message) = frame_out(out)
                        && let Err(err) = sink.send(message).await
                    {
                        return lost(&mut pending, refused, format!("{err}"));
                    }
                }
            }
        }
    }
}
