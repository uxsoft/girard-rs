//! One controller socket without I/O: the relay's challenge, the Noise
//! initiator (`IKpsk2` to pair, `KK` afterwards), framing, `Hello`, and
//! requests matched to their responses. [`super::conn`] drives it over a
//! WebSocket.

use remote_protocol::{
    HostId, PROTOCOL_VERSION, framing,
    noise::{Handshake, Session, Side},
    pairing::{self, PairingOffer},
    relay::{self, AuthRole, ClientMessage, RelayError, RelayMessage},
    rpc::{
        self, Call, ControllerMessage, ErrorCode, HostMessage, PairRequest, PeerInfo, Request,
        Response, Role,
    },
};

use super::keys::ControllerKeys;

/// Who this computer is, in `Hello` and `Pair`.
pub fn client_info(name: &str) -> PeerInfo {
    PeerInfo {
        name: name.to_string(),
        version: env!("CARGO_PKG_VERSION").into(),
        platform: std::env::consts::OS.into(),
    }
}

/// `<relay>/v1/connect/<host>`.
pub fn connect_url(relay_url: &str, host: &str) -> String {
    format!(
        "{}{}",
        relay_url.trim().trim_end_matches('/'),
        relay::CONNECT_PATH.replace("{host_id}", host)
    )
}

/// What the socket is for.
pub enum Purpose {
    /// Pairing from a pasted link, as `device_name`.
    Pair {
        offer: PairingOffer,
        device_name: String,
    },
    /// A session with a paired host.
    Session { host_noise: [u8; 32] },
}

/// What [`ClientCore`] asks the socket, or tells the app.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// A JSON control message for the relay.
    Control(ClientMessage),
    /// A binary frame: one Noise message.
    Frame(Vec<u8>),
    Event(ClientEvent),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ClientEvent {
    /// Pairing: the six-digit code both screens show.
    Code(String),
    /// Pairing: the host approved this computer. It closes the socket next.
    Paired {
        role: Role,
        host: PeerInfo,
    },
    /// Pairing: the host declined.
    Rejected(String),
    /// A session is open.
    Welcome {
        role: Role,
        host: PeerInfo,
    },
    Response(Box<Response>),
    Event(Box<rpc::Event>),
    /// The relay refused; the socket closes next.
    Refused {
        code: RelayError,
        message: String,
    },
    /// The host is broken or not who it should be: close.
    Broken(String),
}

enum Phase {
    /// Waiting for the relay's challenge, then `Ready`.
    Relay,
    Handshake(Box<Handshake>),
    /// Encrypted, waiting for `Welcome` or the pairing answer.
    Open,
    Ready,
    Done,
}

pub struct ClientCore {
    keys: ControllerKeys,
    host: HostId,
    purpose: Purpose,
    name: String,
    phase: Phase,
    session: Option<Session>,
    reassembler: framing::Reassembler,
    next_id: u64,
}

impl ClientCore {
    /// `name` is how this computer introduces itself.
    pub fn new(keys: ControllerKeys, host: HostId, purpose: Purpose, name: String) -> Self {
        Self {
            keys,
            host,
            purpose,
            name,
            phase: Phase::Relay,
            session: None,
            reassembler: framing::Reassembler::default(),
            next_id: 1,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self.phase, Phase::Ready)
    }

    pub fn on_relay(&mut self, message: RelayMessage) -> Vec<Out> {
        match message {
            RelayMessage::Challenge { nonce, .. } => {
                let signature = self.keys.relay.sign(&relay::auth_message(
                    AuthRole::Controller,
                    &nonce,
                    &self.host,
                ));
                let pairing_token = match &self.purpose {
                    Purpose::Pair { offer, .. } => Some(offer.token_hash()),
                    Purpose::Session { .. } => None,
                };
                vec![Out::Control(ClientMessage::AuthController {
                    relay_public: self.keys.relay.public(),
                    signature,
                    pairing_token,
                })]
            }
            RelayMessage::Ready => self.start_handshake(),
            RelayMessage::Error { code, message } => {
                self.phase = Phase::Done;
                vec![Out::Event(ClientEvent::Refused { code, message })]
            }
            _ => Vec::new(),
        }
    }

    fn start_handshake(&mut self) -> Vec<Out> {
        let side = match &self.purpose {
            Purpose::Pair { offer, .. } => Side::PairController {
                device: &self.keys.noise,
                host_public: &offer.host_noise,
                secret: &offer.secret,
            },
            Purpose::Session { host_noise } => Side::SessionController {
                device: &self.keys.noise,
                host_public: host_noise,
            },
        };
        let started = Handshake::new(side, &self.host).and_then(|mut h| {
            let first = h.write(b"")?;
            Ok((h, first))
        });
        match started {
            Ok((handshake, first)) => {
                self.phase = Phase::Handshake(Box::new(handshake));
                vec![Out::Frame(first)]
            }
            Err(err) => self.broken(format!("starting the handshake: {err}")),
        }
    }

    pub fn on_frame(&mut self, bytes: &[u8]) -> Vec<Out> {
        match std::mem::replace(&mut self.phase, Phase::Done) {
            Phase::Handshake(mut handshake) => {
                if let Err(err) = handshake.read(bytes) {
                    // A wrong pairing secret shows here: the PSK is mixed
                    // in at the host's message.
                    return self.broken(format!("the handshake failed: {err}"));
                }
                let code = pairing::confirmation_code(&handshake.handshake_hash());
                match handshake.into_session() {
                    Ok(session) => self.session = Some(session),
                    Err(err) => return self.broken(format!("the handshake failed: {err}")),
                }
                self.phase = Phase::Open;
                let mut out = Vec::new();
                let first = match &self.purpose {
                    Purpose::Pair { device_name, .. } => {
                        out.push(Out::Event(ClientEvent::Code(code)));
                        ControllerMessage::Pair(PairRequest {
                            protocol: PROTOCOL_VERSION,
                            client: client_info(&self.name),
                            device_name: device_name.clone(),
                            relay_public: self.keys.relay.public(),
                        })
                    }
                    Purpose::Session { .. } => ControllerMessage::Hello {
                        protocol: PROTOCOL_VERSION,
                        client: client_info(&self.name),
                        capabilities: Vec::new(),
                    },
                };
                out.extend(self.seal(&first));
                out
            }
            phase @ (Phase::Open | Phase::Ready) => {
                self.phase = phase;
                self.open(bytes)
            }
            phase => {
                self.phase = phase;
                Vec::new()
            }
        }
    }

    fn open(&mut self, ciphertext: &[u8]) -> Vec<Out> {
        let Some(session) = self.session.as_mut() else {
            return Vec::new();
        };
        let Ok(frame) = session.open(ciphertext) else {
            return self.broken("a message didn't decrypt".into());
        };
        let json = match self.reassembler.push(&frame) {
            Ok(Some(json)) => json,
            Ok(None) | Err(remote_protocol::Error::TooLarge) => return Vec::new(),
            Err(_) => return self.broken("a frame was malformed".into()),
        };
        let Ok(message) = serde_json::from_slice::<HostMessage>(&json) else {
            tracing::warn!("remote: a message from the host didn't decode");
            // A response still answers its request, as an error.
            return undecodable_response(&json)
                .map(|response| vec![Out::Event(ClientEvent::Response(Box::new(response)))])
                .unwrap_or_default();
        };
        let event = match message {
            HostMessage::Welcome {
                protocol,
                host,
                role,
            } => {
                if protocol.major != PROTOCOL_VERSION.major {
                    return self.broken(format!(
                        "{} speaks protocol {}.{}, this Girard {}.{}",
                        host.name,
                        protocol.major,
                        protocol.minor,
                        PROTOCOL_VERSION.major,
                        PROTOCOL_VERSION.minor
                    ));
                }
                self.phase = Phase::Ready;
                // A role this version doesn't know only watches.
                let role = if role == Role::Unknown {
                    Role::View
                } else {
                    role
                };
                ClientEvent::Welcome { role, host }
            }
            HostMessage::PairAccepted { role, host, .. } => {
                self.phase = Phase::Done;
                ClientEvent::Paired { role, host }
            }
            HostMessage::PairRejected { reason } => {
                self.phase = Phase::Done;
                ClientEvent::Rejected(reason)
            }
            HostMessage::Response(response) => ClientEvent::Response(Box::new(response)),
            HostMessage::Event(event) => ClientEvent::Event(Box::new(event)),
            HostMessage::Unknown => return Vec::new(),
        };
        vec![Out::Event(event)]
    }

    /// Sends `call`: its request id and the frames, or an error answer at
    /// once while the session isn't ready.
    pub fn request(&mut self, call: Call) -> Result<(u64, Vec<Out>), (ErrorCode, String)> {
        if !self.is_ready() {
            return Err((
                ErrorCode::Unavailable,
                "Not connected to that computer.".into(),
            ));
        }
        let id = self.next_id;
        self.next_id += 1;
        let out = self.seal(&ControllerMessage::Request(Request { id, call }));
        Ok((id, out))
    }

    fn seal(&mut self, message: &ControllerMessage) -> Vec<Out> {
        let Some(session) = self.session.as_mut() else {
            return Vec::new();
        };
        let Ok(json) = serde_json::to_vec(message) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for frame in framing::split(&json) {
            match session.seal(&frame) {
                Ok(sealed) => out.push(Out::Frame(sealed)),
                Err(err) => return self.broken(format!("sealing a frame: {err}")),
            }
        }
        out
    }

    fn broken(&mut self, why: String) -> Vec<Out> {
        tracing::warn!("remote: {why}");
        self.phase = Phase::Done;
        self.session = None;
        vec![Out::Event(ClientEvent::Broken(why))]
    }
}

/// A response this version can't read, by its id: answered as
/// `unsupported` so its caller stops waiting.
pub(super) fn undecodable_response(json: &[u8]) -> Option<Response> {
    let value: serde_json::Value = serde_json::from_slice(json).ok()?;
    if value.get("type")?.as_str()? != "response" {
        return None;
    }
    Some(Response {
        id: value.get("id")?.as_u64()?,
        ok: None,
        error: Some(rpc::RpcError {
            code: ErrorCode::Unsupported,
            message: "The other computer answered with something this version of Girard can't \
                      read. Update Girard here."
                .into(),
        }),
    })
}
