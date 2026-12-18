//! The relay socket (docs/remote-control.md, "The relay"): Girard dials
//! out to `/v1/host`, answers the challenge, keeps the allow-list current,
//! and runs one Noise responder per controller channel: `KK` for paired
//! devices, `IKpsk2` for the one pairing at a time.
//!
//! [`HostCore`] is all of that without I/O; [`run`] drives it over a
//! WebSocket on the shared runtime and reconnects with backoff.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures::{SinkExt as _, StreamExt as _};
use remote_protocol::{
    PROTOCOL_VERSION,
    noise::{Handshake, Side},
    pairing::PairingOffer,
    relay::{self, AuthRole, ClientMessage, HostData, Peer, RelayMessage},
    rpc::{
        Call, ControllerMessage, ErrorCode, HostMessage, PeerInfo, Reply, Request, Response, Role,
    },
};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::devices::{self, Devices, PairedDevice};
use super::keys::HostKeys;
use super::pairing::{PairingFlow, PairingView};
use super::secure::{Opened, Out, Secure};

/// The relay connection, as Settings shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum HostStatus {
    #[default]
    Off,
    Connecting,
    Connected,
    Paused,
    Error(String),
}

/// From the UI to the socket task.
pub enum Command {
    /// The saved devices changed (paired elsewhere, revoked, role).
    SetDevices(Devices),
    StartPairing,
    /// Lets in the device waiting as `device_id`, whose push key is saved.
    Approve {
        device_id: String,
        role: Role,
        push_key: [u8; 32],
    },
    Decline,
    CancelPairing,
    /// A response or event for one device's session.
    Send {
        channel: u32,
        message: Box<HostMessage>,
    },
    /// An event for every device that said hello.
    Broadcast(Box<HostMessage>),
    /// A sealed push ([`ClientMessage::Push`]), refused at once while the
    /// relay isn't ready.
    Push(Box<ClientMessage>),
    Shutdown,
}

/// From the socket task to the UI.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Status(HostStatus),
    Pairing(Option<PairingView>),
    /// The user approved this device: save it.
    Paired(PairedDevice),
    /// An approval arrived after the pairing ended (cancelled, declined,
    /// the phone hung up): the push key saved for it is not needed.
    ApproveRefused {
        device_id: String,
    },
    /// A device finished its handshake.
    Seen {
        device_id: String,
        at: i64,
    },
    /// The devices with an open session.
    Online(Vec<String>),
    /// A request the app answers, with [`Command::Send`] to `channel`.
    Request {
        channel: u32,
        device_id: String,
        role: Role,
        request: Request,
    },
    /// A device's session ended: whatever it subscribed to goes with it.
    Closed {
        channel: u32,
    },
    /// A device asked for something its role doesn't allow: `method`.
    Refused {
        device_id: String,
        method: String,
    },
    /// The relay's answer to push `id`.
    PushResult {
        id: u64,
        ok: bool,
        reason: Option<String>,
    },
}

/// What [`HostCore`] asks the socket to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Control(ClientMessage),
    Data(HostData),
    Event(Event),
}

enum Channel {
    /// The pairing controller, with the relay key the relay authenticated.
    Pairing,
    Handshaking {
        device_id: String,
        handshake: Box<Handshake>,
    },
    Open {
        device_id: String,
        role: Role,
        secure: Box<Secure>,
        /// Answered `Hello` with `Welcome`; requests come after that.
        welcomed: bool,
    },
}

pub struct HostCore {
    keys: HostKeys,
    relay_url: String,
    devices: Devices,
    pairing: Option<PairingFlow>,
    channels: HashMap<u32, Channel>,
    ready: bool,
    info: PeerInfo,
    /// Why the relay refused this socket, which it closes next: kept so
    /// the close doesn't hide it.
    refusal: Option<String>,
}

pub fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

/// Who this host is, in `Welcome` and `PairAccepted`.
pub fn host_info() -> PeerInfo {
    let name = sysinfo::System::host_name().unwrap_or_else(|_| "Girard".into());
    PeerInfo {
        name,
        version: env!("CARGO_PKG_VERSION").into(),
        platform: std::env::consts::OS.into(),
    }
}

impl HostCore {
    pub fn new(keys: HostKeys, relay_url: String, devices: Devices, info: PeerInfo) -> Self {
        Self {
            keys,
            relay_url,
            devices,
            pairing: None,
            channels: HashMap::new(),
            ready: false,
            info,
            refusal: None,
        }
    }

    pub fn allow(&self) -> ClientMessage {
        let pending = self.pairing.as_ref().and_then(PairingFlow::pending);
        devices::allow_message(&self.devices, pending)
    }

    /// The socket closed: every channel with it. A pairing nobody used yet
    /// stays offered on the next connection.
    pub fn disconnected(&mut self) -> Vec<Effect> {
        self.ready = false;
        let had_channels = !self.channels.is_empty();
        let pairing_channel = self.pairing.as_ref().and_then(PairingFlow::channel);
        let mut open: Vec<u32> = self
            .channels
            .iter()
            .filter(|(_, c)| matches!(c, Channel::Open { .. }))
            .map(|(channel, _)| *channel)
            .collect();
        open.sort();
        self.channels.clear();
        let mut effects: Vec<Effect> = open
            .into_iter()
            .map(|channel| Effect::Event(Event::Closed { channel }))
            .collect();
        if let (Some(flow), Some(channel)) = (self.pairing.as_mut(), pairing_channel) {
            flow.on_closed(channel);
            effects.push(self.pairing_event());
        }
        if had_channels {
            effects.push(Effect::Event(Event::Online(Vec::new())));
        }
        effects
    }

    pub fn on_relay(&mut self, message: RelayMessage) -> Vec<Effect> {
        match message {
            RelayMessage::Challenge { nonce, .. } => {
                let host = self.keys.host_id();
                let signature =
                    self.keys
                        .relay
                        .sign(&relay::auth_message(AuthRole::Host, &nonce, &host));
                vec![Effect::Control(ClientMessage::AuthHost {
                    relay_public: self.keys.relay.public(),
                    signature,
                })]
            }
            RelayMessage::Ready => {
                self.ready = true;
                vec![
                    Effect::Control(self.allow()),
                    Effect::Event(Event::Status(HostStatus::Connected)),
                ]
            }
            RelayMessage::Opened { channel, peer } => self.opened(channel, peer),
            RelayMessage::Closed { channel } => self.closed(channel),
            RelayMessage::Error { code, message } => {
                tracing::warn!("remote: the relay refused: {code:?} {message}");
                let error = relay_error(code, &message);
                self.refusal = Some(error.clone());
                vec![Effect::Event(Event::Status(HostStatus::Error(error)))]
            }
            RelayMessage::PushResult { id, ok, reason } => {
                vec![Effect::Event(Event::PushResult { id, ok, reason })]
            }
            RelayMessage::Unknown => Vec::new(),
        }
    }

    fn opened(&mut self, channel: u32, peer: Peer) -> Vec<Effect> {
        if peer.pairing {
            let Some(flow) = self.pairing.as_mut() else {
                return vec![close(channel)];
            };
            self.channels.insert(channel, Channel::Pairing);
            let out = flow.on_opened(channel, peer.relay_public);
            let mut effects = self.outs(out);
            effects.push(self.pairing_event());
            return effects;
        }
        let Some(device) = self.devices.find_by_relay(&peer.relay_public) else {
            return vec![close(channel)];
        };
        let side = Side::SessionHost {
            host: &self.keys.noise,
            device_public: &device.noise_public,
        };
        match Handshake::new(side, &self.keys.host_id()) {
            Ok(handshake) => {
                self.channels.insert(
                    channel,
                    Channel::Handshaking {
                        device_id: device.device_id.clone(),
                        handshake: Box::new(handshake),
                    },
                );
                Vec::new()
            }
            Err(_) => vec![close(channel)],
        }
    }

    fn closed(&mut self, channel: u32) -> Vec<Effect> {
        match self.channels.remove(&channel) {
            Some(Channel::Pairing) => {
                if let Some(flow) = self.pairing.as_mut() {
                    flow.on_closed(channel);
                }
                vec![self.pairing_event()]
            }
            Some(Channel::Open { .. }) => vec![closed(channel), self.online()],
            _ => Vec::new(),
        }
    }

    pub fn on_data(&mut self, data: HostData) -> Vec<Effect> {
        let channel = data.channel;
        let Some(state) = self.channels.remove(&channel) else {
            return Vec::new();
        };
        match state {
            Channel::Pairing => {
                self.channels.insert(channel, Channel::Pairing);
                let Some(flow) = self.pairing.as_mut() else {
                    return vec![close(channel)];
                };
                let before = flow.view();
                let out = flow.on_frame(channel, &data.message);
                let changed = flow.view() != before;
                let mut effects = self.outs(out);
                if changed {
                    effects.push(self.pairing_event());
                }
                effects
            }
            Channel::Handshaking {
                device_id,
                mut handshake,
            } => {
                let reply = handshake
                    .read(&data.message)
                    .and_then(|_| handshake.write(b""));
                let (Ok(reply), Some(role)) = (reply, self.devices.get(&device_id).map(|d| d.role))
                else {
                    return vec![close(channel)];
                };
                let Ok(session) = handshake.into_session() else {
                    return vec![close(channel)];
                };
                let now = unix_now();
                self.devices.touch(&device_id, now);
                self.channels.insert(
                    channel,
                    Channel::Open {
                        device_id: device_id.clone(),
                        role,
                        secure: Box::new(Secure::new(channel, session)),
                        welcomed: false,
                    },
                );
                vec![
                    data_effect(channel, reply),
                    Effect::Event(Event::Seen { device_id, at: now }),
                    self.online(),
                ]
            }
            Channel::Open {
                device_id,
                role,
                mut secure,
                mut welcomed,
            } => {
                let effects = match secure.open(&data.message) {
                    Opened::Partial | Opened::Skipped => Vec::new(),
                    Opened::Broken => return vec![close(channel), closed(channel), self.online()],
                    Opened::Message(json) => match self.answer(&json, role, &mut welcomed) {
                        Some(Answer::Send(message)) => {
                            let out = secure.send(&message);
                            if out.contains(&Out::Close(channel)) {
                                return vec![close(channel), closed(channel), self.online()];
                            }
                            self.outs(out)
                        }
                        Some(Answer::Refuse(message, method)) => {
                            let mut effects = self.outs(secure.send(&message));
                            effects.push(Effect::Event(Event::Refused {
                                device_id: device_id.clone(),
                                method,
                            }));
                            effects
                        }
                        Some(Answer::Forward(request)) => {
                            vec![Effect::Event(Event::Request {
                                channel,
                                device_id: device_id.clone(),
                                role,
                                request,
                            })]
                        }
                        Some(Answer::Close) => {
                            return vec![close(channel), closed(channel), self.online()];
                        }
                        None => Vec::new(),
                    },
                };
                self.channels.insert(
                    channel,
                    Channel::Open {
                        device_id,
                        role,
                        secure,
                        welcomed,
                    },
                );
                effects
            }
        }
    }

    /// The reply to one message of a paired device. Roles are enforced
    /// here, on the host: a device that may only watch never reaches the
    /// app with a call that changes anything. What the host can't answer
    /// itself goes to the app as [`Event::Request`].
    fn answer(&self, json: &[u8], role: Role, welcomed: &mut bool) -> Option<Answer> {
        let refuse = |id, code, message: &str| {
            Some(Answer::Send(Box::new(HostMessage::Response(
                Response::error(id, code, message),
            ))))
        };
        match ControllerMessage::decode(json) {
            Ok(ControllerMessage::Hello { protocol, .. }) => {
                if protocol.major != PROTOCOL_VERSION.major {
                    return Some(Answer::Close);
                }
                *welcomed = true;
                Some(Answer::Send(Box::new(HostMessage::Welcome {
                    protocol: PROTOCOL_VERSION,
                    host: self.info.clone(),
                    role,
                })))
            }
            Ok(ControllerMessage::Request(request)) => {
                if !*welcomed {
                    return refuse(request.id, ErrorCode::Invalid, "Say hello first.");
                }
                if role != Role::Full && !request.call.is_read_only() {
                    let method = serde_json::to_value(&request.call)
                        .ok()
                        .and_then(|v| v["method"].as_str().map(str::to_string))
                        .unwrap_or_default();
                    return Some(Answer::Refuse(
                        Box::new(HostMessage::Response(Response::error(
                            request.id,
                            ErrorCode::Forbidden,
                            "This device can only watch.",
                        ))),
                        method,
                    ));
                }
                if request.call == Call::Ping {
                    return Some(Answer::Send(Box::new(HostMessage::Response(Response::ok(
                        request.id,
                        Reply::Pong,
                    )))));
                }
                Some(Answer::Forward(request))
            }
            Ok(ControllerMessage::Pair(_) | ControllerMessage::Unknown) => None,
            Err(undecodable) => undecodable
                .response()
                .map(|r| Answer::Send(Box::new(HostMessage::Response(r)))),
        }
    }

    /// Seals `message` for one device's session; nothing if it is gone.
    pub fn send(&mut self, channel: u32, message: &HostMessage) -> Vec<Effect> {
        let Some(Channel::Open { secure, .. }) = self.channels.get_mut(&channel) else {
            return Vec::new();
        };
        let out = secure.send(message);
        if out.contains(&Out::Close(channel)) {
            self.channels.remove(&channel);
            return vec![close(channel), closed(channel), self.online()];
        }
        self.outs(out)
    }

    /// An already sealed push ([`ClientMessage::Push`]) for the relay to
    /// deliver. While it isn't ready the push is refused at once, as
    /// `not_connected`, so the UI doesn't wait for a result.
    pub fn push(&self, message: ClientMessage) -> Vec<Effect> {
        match message {
            ClientMessage::Push { id, .. } if !self.ready => {
                vec![Effect::Event(Event::PushResult {
                    id,
                    ok: false,
                    reason: Some("not_connected".into()),
                })]
            }
            message => vec![Effect::Control(message)],
        }
    }

    /// Seals `message` for every device that said hello.
    pub fn broadcast(&mut self, message: &HostMessage) -> Vec<Effect> {
        let mut channels: Vec<u32> = self
            .channels
            .iter()
            .filter(|(_, c)| matches!(c, Channel::Open { welcomed: true, .. }))
            .map(|(channel, _)| *channel)
            .collect();
        channels.sort();
        channels
            .into_iter()
            .flat_map(|channel| self.send(channel, message))
            .collect()
    }

    /// Replaces the devices: the allow-list follows, and channels of a
    /// device that is gone or has another role are closed so it reconnects
    /// with the role it has now.
    pub fn set_devices(&mut self, devices: Devices) -> Vec<Effect> {
        self.devices = devices;
        let mut effects = Vec::new();
        if self.ready {
            effects.push(Effect::Control(self.allow()));
        }
        let stale: Vec<u32> = self
            .channels
            .iter()
            .filter_map(|(channel, state)| {
                let (device_id, role) = match state {
                    Channel::Open {
                        device_id, role, ..
                    } => (device_id, Some(*role)),
                    Channel::Handshaking { device_id, .. } => (device_id, None),
                    Channel::Pairing => return None,
                };
                let keep = self
                    .devices
                    .get(device_id)
                    .is_some_and(|d| role.is_none_or(|r| r == d.role));
                (!keep).then_some(*channel)
            })
            .collect();
        for channel in &stale {
            if let Some(Channel::Open { .. }) = self.channels.remove(channel) {
                effects.push(closed(*channel));
            }
            effects.push(close(*channel));
        }
        if !stale.is_empty() {
            effects.push(self.online());
        }
        effects
    }

    /// A fresh offer. One that was showing is withdrawn quietly: the UI
    /// already moved on from it.
    pub fn start_pairing(&mut self, now: i64) -> Vec<Effect> {
        let mut effects = self.withdraw_pairing();
        match PairingOffer::new(
            self.relay_url.clone(),
            self.keys.noise.public,
            self.keys.relay.public(),
            now,
        ) {
            Ok(offer) => {
                self.pairing = Some(PairingFlow::new(offer, self.keys.noise.clone()));
                if self.ready {
                    effects.push(Effect::Control(self.allow()));
                }
                effects.push(self.pairing_event());
            }
            Err(err) => effects.push(Effect::Event(Event::Pairing(Some(PairingView::Finished(
                super::pairing::Outcome::Failed(format!("This relay can't pair devices: {err}")),
            ))))),
        }
        effects
    }

    pub fn approve(
        &mut self,
        device_id: &str,
        role: Role,
        push_key: [u8; 32],
        now: i64,
    ) -> Vec<Effect> {
        let refused = || {
            vec![Effect::Event(Event::ApproveRefused {
                device_id: device_id.to_string(),
            })]
        };
        // Only the device the user saw, still waiting.
        let waiting = self.pairing.as_ref().map(PairingFlow::view);
        if !matches!(&waiting, Some(PairingView::Approve { device_id: id, .. }) if id == device_id)
        {
            return refused();
        }
        let Some(flow) = self.pairing.as_mut() else {
            return refused();
        };
        let Some((device, out)) = flow.approve(role, push_key, self.info.clone(), now) else {
            return refused();
        };
        let mut effects = self.outs(out);
        effects.extend(self.close_pairing_channels());
        self.devices.add(device.clone());
        effects.push(Effect::Event(Event::Paired(device)));
        if self.ready {
            effects.push(Effect::Control(self.allow()));
        }
        effects.push(self.pairing_event());
        effects
    }

    pub fn decline(&mut self) -> Vec<Effect> {
        let Some(flow) = self.pairing.as_mut() else {
            return Vec::new();
        };
        let out = flow.decline();
        let mut effects = self.outs(out);
        effects.extend(self.close_pairing_channels());
        if self.ready {
            effects.push(Effect::Control(self.allow()));
        }
        effects.push(self.pairing_event());
        effects
    }

    /// The dialog closed: the offer is withdrawn and the UI shows none.
    pub fn cancel_pairing(&mut self) -> Vec<Effect> {
        if self.pairing.is_none() {
            return Vec::new();
        }
        let mut effects = self.withdraw_pairing();
        if self.ready {
            effects.push(Effect::Control(self.allow()));
        }
        effects.push(Effect::Event(Event::Pairing(None)));
        effects
    }

    /// Drops the offer, closing its channel, without telling the UI.
    fn withdraw_pairing(&mut self) -> Vec<Effect> {
        let Some(mut flow) = self.pairing.take() else {
            return Vec::new();
        };
        let out = flow.cancel();
        let mut effects = self.outs(out);
        effects.extend(self.close_pairing_channels());
        effects
    }

    fn close_pairing_channels(&mut self) -> Vec<Effect> {
        let channels: Vec<u32> = self
            .channels
            .iter()
            .filter(|(_, state)| matches!(state, Channel::Pairing))
            .map(|(channel, _)| *channel)
            .collect();
        channels
            .into_iter()
            .map(|channel| {
                self.channels.remove(&channel);
                close(channel)
            })
            .collect()
    }

    /// Why the relay refused the socket that just closed, once.
    pub fn take_refusal(&mut self) -> Option<String> {
        self.refusal.take()
    }

    /// Expires an unused offer.
    pub fn tick(&mut self, now: i64) -> Vec<Effect> {
        if !self.pairing.as_mut().is_some_and(|flow| flow.tick(now)) {
            return Vec::new();
        }
        let mut effects = Vec::new();
        if self.ready {
            effects.push(Effect::Control(self.allow()));
        }
        effects.push(self.pairing_event());
        effects
    }

    fn pairing_event(&self) -> Effect {
        Effect::Event(Event::Pairing(self.pairing.as_ref().map(PairingFlow::view)))
    }

    fn online(&self) -> Effect {
        let mut ids: Vec<String> = self
            .channels
            .values()
            .filter_map(|c| match c {
                Channel::Open { device_id, .. } => Some(device_id.clone()),
                _ => None,
            })
            .collect();
        ids.sort();
        ids.dedup();
        Effect::Event(Event::Online(ids))
    }

    fn outs(&mut self, out: Vec<Out>) -> Vec<Effect> {
        out.into_iter()
            .map(|o| match o {
                Out::Frame { channel, message } => data_effect(channel, message),
                Out::Close(channel) => {
                    self.channels.remove(&channel);
                    close(channel)
                }
            })
            .collect()
    }
}

enum Answer {
    Send(Box<HostMessage>),
    /// A refusal to log: the method refused.
    Refuse(Box<HostMessage>, String),
    Forward(Request),
    Close,
}

fn close(channel: u32) -> Effect {
    Effect::Control(ClientMessage::Close { channel })
}

fn closed(channel: u32) -> Effect {
    Effect::Event(Event::Closed { channel })
}

fn data_effect(channel: u32, message: Vec<u8>) -> Effect {
    Effect::Data(HostData { channel, message })
}

fn relay_error(code: relay::RelayError, message: &str) -> String {
    use relay::RelayError::*;
    match code {
        Unauthorized => "The relay didn't accept this computer's key.".into(),
        RateLimited => "The relay is busy. Trying again shortly.".into(),
        Protocol => "The relay and Girard don't understand each other.".into(),
        _ if message.is_empty() => "The relay refused the connection.".into(),
        _ => message.to_string(),
    }
}

/// `<relay>/v1/host`.
pub fn host_url(relay: &str) -> String {
    format!("{}{}", relay.trim().trim_end_matches('/'), relay::HOST_PATH)
}

/// The wait before reconnect attempt `attempt` (from 0): doubling from a
/// second up to a minute, give or take a quarter.
pub fn backoff(attempt: u32, jitter: f64) -> Duration {
    let base = (1u64 << attempt.min(6)).min(60) as f64;
    Duration::from_secs_f64(base * (0.75 + 0.5 * jitter.clamp(0.0, 1.0)))
}

fn jitter() -> f64 {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b) as f64 / u32::MAX as f64
}

/// Sends `effects`' events to the UI; the rest are for the socket.
fn emit(effects: Vec<Effect>, events: &mpsc::UnboundedSender<Event>) -> Vec<Effect> {
    effects
        .into_iter()
        .filter_map(|e| match e {
            Effect::Event(event) => {
                let _ = events.send(event);
                None
            }
            other => Some(other),
        })
        .collect()
}

/// Runs the host until [`Command::Shutdown`] or the UI goes away.
pub async fn run(
    keys: HostKeys,
    relay_url: String,
    devices: Devices,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: mpsc::UnboundedSender<Event>,
) {
    let mut core = HostCore::new(keys, relay_url.clone(), devices, host_info());
    let url = host_url(&relay_url);
    let mut attempt = 0u32;
    loop {
        if events.send(Event::Status(HostStatus::Connecting)).is_err() {
            return;
        }
        // Connecting, still taking commands and expiring an offer.
        let connect = tokio::time::timeout(
            Duration::from_secs(20),
            tokio_tungstenite::connect_async(url.as_str()),
        );
        tokio::pin!(connect);
        let mut ticker = tokio::time::interval(Duration::from_secs(1));
        let connected = loop {
            tokio::select! {
                connected = &mut connect => break connected,
                command = commands.recv() => match command {
                    Some(Command::Shutdown) | None => return,
                    Some(command) => {
                        emit(apply(&mut core, command), &events);
                    }
                },
                _ = ticker.tick() => {
                    emit(core.tick(unix_now()), &events);
                }
            }
        };
        let error = match connected {
            Ok(Ok((ws, _))) => {
                let (sink, stream) = ws.split();
                match serve(
                    &mut core,
                    stream,
                    sink,
                    &mut commands,
                    &events,
                    &mut attempt,
                )
                .await
                {
                    Served::Shutdown => return,
                    Served::Lost(error) => error,
                }
            }
            Ok(Err(err)) => format!("{err}"),
            Err(_) => "The relay didn't answer.".to_string(),
        };
        emit(core.disconnected(), &events);
        tracing::info!("remote: relay connection lost: {error}");
        // A refusal says why; the close that follows it doesn't.
        let shown = core.take_refusal().unwrap_or_else(|| friendly(&error));
        let _ = events.send(Event::Status(HostStatus::Error(shown)));
        // Wait, still taking commands so the UI stays in step.
        let wait = tokio::time::sleep(backoff(attempt, jitter()));
        attempt = attempt.saturating_add(1);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                command = commands.recv() => match command {
                    Some(Command::Shutdown) | None => return,
                    Some(command) => {
                        emit(apply(&mut core, command), &events);
                    }
                },
                _ = ticker.tick() => {
                    emit(core.tick(unix_now()), &events);
                }
            }
        }
    }
}

/// How [`serve`] ended.
pub enum Served {
    /// [`Command::Shutdown`], or the UI went away.
    Shutdown,
    /// The socket closed or failed: reconnect.
    Lost(String),
}

/// Runs `core` over one connected socket until it closes or the UI shuts
/// it down. Generic over the transport so a test can drive the real loop
/// over channels, without a relay.
pub async fn serve<S, K, E>(
    core: &mut HostCore,
    mut stream: S,
    mut sink: K,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    events: &mpsc::UnboundedSender<Event>,
    attempt: &mut u32,
) -> Served
where
    S: futures::Stream<Item = Result<Message, E>> + Unpin,
    K: futures::Sink<Message> + Unpin,
    K::Error: std::fmt::Display,
    E: std::fmt::Display,
{
    let mut ticker = tokio::time::interval(Duration::from_secs(1));
    loop {
        let effects = tokio::select! {
            frame = stream.next() => match frame {
                Some(Ok(Message::Text(text))) => match serde_json::from_str::<RelayMessage>(&text) {
                    Ok(message) => {
                        if message == RelayMessage::Ready {
                            *attempt = 0;
                        }
                        core.on_relay(message)
                    }
                    Err(_) => Vec::new(),
                },
                Some(Ok(Message::Binary(bytes))) => match HostData::decode(&bytes) {
                    Ok(data) => core.on_data(data),
                    Err(_) => Vec::new(),
                },
                Some(Ok(Message::Close(_))) | None => {
                    return Served::Lost("The relay closed the connection.".to_string());
                }
                Some(Ok(_)) => Vec::new(),
                Some(Err(err)) => return Served::Lost(format!("{err}")),
            },
            command = commands.recv() => match command {
                Some(Command::Shutdown) | None => {
                    let _ = sink.close().await;
                    return Served::Shutdown;
                }
                Some(command) => apply(core, command),
            },
            _ = ticker.tick() => core.tick(unix_now()),
        };
        for effect in emit(effects, events) {
            let message = match effect {
                Effect::Control(control) => match serde_json::to_string(&control) {
                    Ok(text) => Message::text(text),
                    Err(_) => continue,
                },
                Effect::Data(data) => Message::binary(data.encode()),
                Effect::Event(_) => continue,
            };
            if let Err(err) = sink.send(message).await {
                return Served::Lost(format!("{err}"));
            }
        }
    }
}

fn apply(core: &mut HostCore, command: Command) -> Vec<Effect> {
    let now = unix_now();
    match command {
        Command::SetDevices(devices) => core.set_devices(devices),
        Command::StartPairing => core.start_pairing(now),
        Command::Approve {
            device_id,
            role,
            push_key,
        } => core.approve(&device_id, role, push_key, now),
        Command::Decline => core.decline(),
        Command::CancelPairing => core.cancel_pairing(),
        Command::Send { channel, message } => core.send(channel, &message),
        Command::Broadcast(message) => core.broadcast(&message),
        Command::Push(message) => core.push(*message),
        Command::Shutdown => Vec::new(),
    }
}

pub fn friendly(error: &str) -> String {
    if error.contains("dns") || error.contains("failed to lookup") {
        "Couldn't find the relay.".into()
    } else if error.contains("Connection refused") {
        "The relay isn't running.".into()
    } else {
        let mut text = error.to_string();
        if let Some(first) = text.get(..1) {
            text = first.to_uppercase() + &text[1..];
        }
        if !text.ends_with('.') {
            text.push('.');
        }
        text
    }
}

/// What testing a relay found.
#[derive(Clone, Debug, PartialEq)]
pub struct TestResult {
    /// The relay's version.
    pub relay: String,
    pub latency: Duration,
}

/// Whether `url` is a Girard relay: connects to `/v1/host` and reads its
/// challenge, then closes without signing in, so the connection in use is
/// left alone.
pub async fn test_relay(url: String) -> anyhow::Result<TestResult> {
    remote_protocol::pairing::check_relay(&url)
        .map_err(|_| anyhow::anyhow!("Use a wss:// address (ws:// only for this computer)."))?;
    let started = Instant::now();
    let attempt = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(host_url(&url))
            .await
            .map_err(|e| anyhow::anyhow!(friendly(&format!("{e}"))))?;
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    let latency = started.elapsed();
                    let _ = ws.close(None).await;
                    return match serde_json::from_str::<RelayMessage>(&text) {
                        Ok(RelayMessage::Challenge { relay, .. }) => {
                            Ok(TestResult { relay, latency })
                        }
                        _ => Err(anyhow::anyhow!(
                            "Something answered, but not a Girard relay."
                        )),
                    };
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(_)) => anyhow::bail!("Something answered, but not a Girard relay."),
                Some(Err(err)) => anyhow::bail!(friendly(&format!("{err}"))),
                None => anyhow::bail!("The relay closed the connection."),
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), attempt)
        .await
        .map_err(|_| anyhow::anyhow!("The relay didn't answer within 10 seconds."))?
}
