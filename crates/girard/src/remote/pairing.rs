//! Pairing a device (docs/remote-control.md, "Pairing"): an offer shown as
//! a QR code, the `IKpsk2` handshake with whoever scanned it, the six-digit
//! code, and the user's answer. [`PairingFlow`] is the host's side of one
//! offer, without I/O: [`super::host`] feeds it the relay's frames.
//!
//! An offer is spent by whatever happens to it (accepted, declined, expired,
//! cancelled, or a handshake that fails), and is then off the allow-list.

use remote_protocol::{
    DeviceId, NoiseKeypair,
    noise::{Handshake, Side},
    pairing::{self, PairingOffer},
    relay::PendingPairing,
    rpc::{ControllerMessage, HostMessage, PairRequest, PeerInfo, Role},
};

use super::devices::PairedDevice;
use super::secure::{Opened, Out, Secure};

/// How one offer ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Accepted {
        device_id: String,
        name: String,
    },
    Declined,
    Expired,
    Cancelled,
    /// The handshake or the device's request failed.
    Failed(String),
}

/// What the pairing dialog shows.
#[derive(Clone, Debug, PartialEq)]
pub enum PairingView {
    /// The QR code, until `expires_at` (unix seconds).
    Waiting {
        uri: String,
        relay: String,
        expires_at: i64,
    },
    /// Someone scanned it and completed the handshake.
    Connecting,
    Approve {
        device_id: String,
        name: String,
        platform: String,
        code: String,
    },
    Finished(Outcome),
}

enum State {
    Waiting,
    Handshaking {
        channel: u32,
        handshake: Box<Handshake>,
    },
    /// The handshake is done; the device's `Pair` request is next.
    Joined {
        secure: Secure,
        noise_public: [u8; 32],
        code: String,
    },
    AwaitingApproval {
        secure: Secure,
        noise_public: [u8; 32],
        code: String,
        request: PairRequest,
    },
    Finished(Outcome),
}

pub struct PairingFlow {
    offer: PairingOffer,
    noise: NoiseKeypair,
    state: State,
    /// The relay key the relay authenticated for the pairing controller.
    /// The device's `Pair` request must name the same one, or it could
    /// claim another device's id.
    peer_relay: Option<[u8; 32]>,
}

impl PairingFlow {
    pub fn new(offer: PairingOffer, noise: NoiseKeypair) -> Self {
        Self {
            offer,
            noise,
            state: State::Waiting,
            peer_relay: None,
        }
    }

    /// The token the relay lets through once, while nobody has used it.
    pub fn pending(&self) -> Option<PendingPairing> {
        matches!(self.state, State::Waiting).then(|| PendingPairing {
            token_hash: self.offer.token_hash(),
            expires_at: self.offer.expires_at,
        })
    }

    pub fn channel(&self) -> Option<u32> {
        match &self.state {
            State::Handshaking { channel, .. } => Some(*channel),
            State::Joined { secure, .. } | State::AwaitingApproval { secure, .. } => {
                Some(secure.channel)
            }
            State::Waiting | State::Finished(_) => None,
        }
    }

    pub fn is_finished(&self) -> bool {
        matches!(self.state, State::Finished(_))
    }

    pub fn view(&self) -> PairingView {
        match &self.state {
            State::Waiting => PairingView::Waiting {
                uri: self.offer.to_uri(),
                relay: self.offer.relay.clone(),
                expires_at: self.offer.expires_at,
            },
            State::Handshaking { .. } | State::Joined { .. } => PairingView::Connecting,
            State::AwaitingApproval { code, request, .. } => PairingView::Approve {
                device_id: DeviceId::from_relay_public(&request.relay_public).0,
                name: request.device_name.clone(),
                platform: request.client.platform.clone(),
                code: code.clone(),
            },
            State::Finished(outcome) => PairingView::Finished(outcome.clone()),
        }
    }

    /// A pairing controller connected on `channel`, signed in to the relay
    /// with `peer_relay`.
    pub fn on_opened(&mut self, channel: u32, peer_relay: [u8; 32]) -> Vec<Out> {
        if !matches!(self.state, State::Waiting) {
            return vec![Out::Close(channel)];
        }
        self.peer_relay = Some(peer_relay);
        let side = Side::PairHost {
            host: &self.noise,
            secret: &self.offer.secret,
        };
        match Handshake::new(side, &self.offer.host) {
            Ok(handshake) => {
                self.state = State::Handshaking {
                    channel,
                    handshake: Box::new(handshake),
                };
                Vec::new()
            }
            Err(err) => self.fail(format!("{err}"), Some(channel)),
        }
    }

    /// A frame from the pairing controller.
    pub fn on_frame(&mut self, channel: u32, message: &[u8]) -> Vec<Out> {
        if self.channel() != Some(channel) {
            return Vec::new();
        }
        match std::mem::replace(&mut self.state, State::Waiting) {
            State::Handshaking { mut handshake, .. } => {
                let reply = handshake.read(message).and_then(|_| handshake.write(b""));
                let reply = match reply {
                    Ok(reply) => reply,
                    Err(_) => {
                        return self.fail(
                            "The device couldn't prove it scanned this code.".into(),
                            Some(channel),
                        );
                    }
                };
                let Some(noise_public) = handshake.remote_static() else {
                    return self.fail("The device sent no key.".into(), Some(channel));
                };
                let code = pairing::confirmation_code(&handshake.handshake_hash());
                match handshake.into_session() {
                    Ok(session) => {
                        self.state = State::Joined {
                            secure: Secure::new(channel, session),
                            noise_public,
                            code,
                        };
                        vec![Out::Frame {
                            channel,
                            message: reply,
                        }]
                    }
                    Err(err) => self.fail(format!("{err}"), Some(channel)),
                }
            }
            State::Joined {
                mut secure,
                noise_public,
                code,
            } => match secure.open(message) {
                Opened::Partial | Opened::Skipped => {
                    self.state = State::Joined {
                        secure,
                        noise_public,
                        code,
                    };
                    Vec::new()
                }
                Opened::Message(json) => match ControllerMessage::decode(&json) {
                    Ok(ControllerMessage::Pair(request))
                        if self.peer_relay != Some(request.relay_public) =>
                    {
                        self.fail(
                            "The device's key doesn't match the one it connected with.".into(),
                            Some(channel),
                        )
                    }
                    Ok(ControllerMessage::Pair(mut request)) => {
                        // Shown in the approval prompt, then the device
                        // list and activity log.
                        request.device_name = super::devices::cleaned_name(&request.device_name);
                        self.state = State::AwaitingApproval {
                            secure,
                            noise_public,
                            code,
                            request,
                        };
                        Vec::new()
                    }
                    _ => self.fail("The device didn't ask to pair.".into(), Some(channel)),
                },
                Opened::Broken => self.fail("The connection broke.".into(), Some(channel)),
            },
            // Nothing more is expected while the user decides.
            other => {
                self.state = other;
                Vec::new()
            }
        }
    }

    /// The relay dropped `channel`.
    pub fn on_closed(&mut self, channel: u32) {
        if self.channel() == Some(channel) {
            self.state = State::Finished(Outcome::Failed("The device disconnected.".into()));
        }
    }

    /// Expires an offer nobody used in time. An approval already waiting
    /// stays: the device proved it scanned the code. Whether it changed.
    pub fn tick(&mut self, now: i64) -> bool {
        if matches!(self.state, State::Waiting) && now > self.offer.expires_at {
            self.state = State::Finished(Outcome::Expired);
            return true;
        }
        false
    }

    /// Lets the device in with `role` and `push_key` (already in the
    /// keychain): the device to save, and the frames that tell it.
    pub fn approve(
        &mut self,
        role: Role,
        push_key: [u8; 32],
        host: PeerInfo,
        now: i64,
    ) -> Option<(PairedDevice, Vec<Out>)> {
        let State::AwaitingApproval {
            mut secure,
            noise_public,
            request,
            ..
        } = std::mem::replace(&mut self.state, State::Waiting)
        else {
            return None;
        };
        let device_id = DeviceId::from_relay_public(&request.relay_public);
        let mut out = secure.send(&HostMessage::PairAccepted {
            device_id: device_id.clone(),
            role,
            host,
            push_key,
        });
        out.push(Out::Close(secure.channel));
        let device = PairedDevice {
            device_id: device_id.0.clone(),
            name: request.device_name.clone(),
            platform: request.client.platform.clone(),
            noise_public,
            relay_public: request.relay_public,
            role,
            paired_at: now,
            last_seen: Some(now),
            apns_token: None,
            push_key_id: format!("push.{}", device_id.0),
            push_enabled: true,
            push_finished: false,
        };
        self.state = State::Finished(Outcome::Accepted {
            device_id: device_id.0,
            name: request.device_name,
        });
        Some((device, out))
    }

    pub fn decline(&mut self) -> Vec<Out> {
        let channel = self.channel();
        if let State::AwaitingApproval { secure, .. } = &mut self.state {
            let mut out = secure.send(&HostMessage::PairRejected {
                reason: "declined".into(),
            });
            out.push(Out::Close(secure.channel));
            self.state = State::Finished(Outcome::Declined);
            return out;
        }
        self.finish(Outcome::Declined, channel)
    }

    /// The user closed the dialog.
    pub fn cancel(&mut self) -> Vec<Out> {
        if self.is_finished() {
            return Vec::new();
        }
        if matches!(self.state, State::AwaitingApproval { .. }) {
            let out = self.decline();
            self.state = State::Finished(Outcome::Cancelled);
            return out;
        }
        let channel = self.channel();
        self.finish(Outcome::Cancelled, channel)
    }

    fn fail(&mut self, reason: String, channel: Option<u32>) -> Vec<Out> {
        self.finish(Outcome::Failed(reason), channel)
    }

    fn finish(&mut self, outcome: Outcome, channel: Option<u32>) -> Vec<Out> {
        self.state = State::Finished(outcome);
        channel.map(Out::Close).into_iter().collect()
    }
}

/// The QR code's modules for `text`, row by row (`true` is dark).
pub fn qr_modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M).ok()?;
    let width = code.width();
    let modules = code
        .to_colors()
        .into_iter()
        .map(|c| c == qrcode::Color::Dark)
        .collect();
    Some((width, modules))
}
