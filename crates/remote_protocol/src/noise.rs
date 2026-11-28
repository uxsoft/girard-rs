//! The end-to-end Noise sessions between a controller and its host.
//!
//! The controller always starts. Pairing runs [`PAIR_PATTERN`]: the
//! controller knows the host's static key from the QR code, and both mix in
//! the code's one-time secret, so only whoever scanned it gets through, and
//! the host learns the controller's static key. Every later connection runs
//! [`SESSION_PATTERN`], where both static keys are already known.
//!
//! The prologue binds each session to its purpose and to the host id the
//! relay routed it to, so a relay can't splice a session onto another host.
//!
//! Only ChaChaPoly, SHA-256 and X25519 are used, which CryptoKit offers.

use snow::{Builder, HandshakeState, TransportState};

use crate::{Error, HostId, NoiseKeypair, Result};

pub const PAIR_PATTERN: &str = "Noise_IKpsk2_25519_ChaChaPoly_SHA256";
pub const SESSION_PATTERN: &str = "Noise_KK_25519_ChaChaPoly_SHA256";

/// A Noise message's limit; ciphertext includes a 16-byte tag.
pub const MAX_MESSAGE: usize = 65535;
pub const TAG_LEN: usize = 16;
/// The most plaintext one transport message carries.
pub const MAX_PLAINTEXT: usize = MAX_MESSAGE - TAG_LEN;

/// `"girard-pair/1" || 0x00 || host id` for pairing,
/// `"girard-remote/1" || 0x00 || host id` for sessions.
pub fn prologue(pairing: bool, host: &HostId) -> Vec<u8> {
    let tag: &[u8] = if pairing {
        b"girard-pair/1"
    } else {
        b"girard-remote/1"
    };
    [tag, &[0], host.as_str().as_bytes()].concat()
}

/// A Noise handshake in progress.
pub struct Handshake {
    state: HandshakeState,
}

/// What a handshake is for, and the keys each side brings to it.
pub enum Side<'a> {
    PairController {
        device: &'a NoiseKeypair,
        host_public: &'a [u8; 32],
        secret: &'a [u8; 32],
    },
    PairHost {
        host: &'a NoiseKeypair,
        secret: &'a [u8; 32],
    },
    SessionController {
        device: &'a NoiseKeypair,
        host_public: &'a [u8; 32],
    },
    SessionHost {
        host: &'a NoiseKeypair,
        device_public: &'a [u8; 32],
    },
}

impl Handshake {
    pub fn new(side: Side<'_>, host: &HostId) -> Result<Self> {
        Self::build(side, host, None)
    }

    /// With a fixed ephemeral key, for test vectors only.
    #[doc(hidden)]
    pub fn with_ephemeral(side: Side<'_>, host: &HostId, ephemeral: &[u8; 32]) -> Result<Self> {
        Self::build(side, host, Some(ephemeral))
    }

    fn build(side: Side<'_>, host: &HostId, ephemeral: Option<&[u8; 32]>) -> Result<Self> {
        let pairing = matches!(side, Side::PairController { .. } | Side::PairHost { .. });
        let pattern = if pairing {
            PAIR_PATTERN
        } else {
            SESSION_PATTERN
        };
        let prologue = prologue(pairing, host);
        let params = pattern.parse().map_err(Error::Noise)?;
        let mut builder = Builder::new(params).prologue(&prologue)?;
        if let Some(ephemeral) = ephemeral {
            builder = builder.fixed_ephemeral_key_for_testing_only(ephemeral);
        }
        let state = match side {
            Side::PairController {
                device,
                host_public,
                secret,
            } => builder
                .local_private_key(&device.private)?
                .remote_public_key(host_public)?
                .psk(2, secret)?
                .build_initiator()?,
            Side::PairHost { host, secret } => builder
                .local_private_key(&host.private)?
                .psk(2, secret)?
                .build_responder()?,
            Side::SessionController {
                device,
                host_public,
            } => builder
                .local_private_key(&device.private)?
                .remote_public_key(host_public)?
                .build_initiator()?,
            Side::SessionHost {
                host,
                device_public,
            } => builder
                .local_private_key(&host.private)?
                .remote_public_key(device_public)?
                .build_responder()?,
        };
        Ok(Self { state })
    }

    /// The next handshake message, carrying `payload` (encrypted once the
    /// pattern allows; keep it empty before that).
    pub fn write(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        let mut out = vec![0; MAX_MESSAGE];
        let n = self.state.write_message(payload, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    /// Reads the other side's handshake message, returning its payload.
    pub fn read(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        let mut out = vec![0; MAX_MESSAGE];
        let n = self.state.read_message(message, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// The other side's static key, once the handshake has revealed it.
    pub fn remote_static(&self) -> Option<[u8; 32]> {
        self.state
            .get_remote_static()
            .and_then(|k| k.try_into().ok())
    }

    pub fn handshake_hash(&self) -> [u8; 32] {
        self.state
            .get_handshake_hash()
            .try_into()
            .expect("SHA-256 hash")
    }

    pub fn into_session(self) -> Result<Session> {
        let handshake_hash = self.handshake_hash();
        let remote_static = self.remote_static();
        Ok(Session {
            transport: self.state.into_transport_mode()?,
            handshake_hash,
            remote_static,
        })
    }
}

/// An established session: each message is sealed with the next nonce, so
/// messages must arrive in order, as they do over one WebSocket.
pub struct Session {
    transport: TransportState,
    handshake_hash: [u8; 32],
    remote_static: Option<[u8; 32]>,
}

impl Session {
    pub fn seal(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        if plaintext.len() > MAX_PLAINTEXT {
            return Err(Error::TooLarge);
        }
        let mut out = vec![0; plaintext.len() + TAG_LEN];
        let n = self.transport.write_message(plaintext, &mut out)?;
        out.truncate(n);
        Ok(out)
    }

    pub fn open(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>> {
        let mut out = vec![0; ciphertext.len()];
        let n = self
            .transport
            .read_message(ciphertext, &mut out)
            .map_err(|_| Error::Decrypt)?;
        out.truncate(n);
        Ok(out)
    }

    /// Identifies this session; the pairing code is derived from it.
    pub fn handshake_hash(&self) -> [u8; 32] {
        self.handshake_hash
    }

    pub fn remote_static(&self) -> Option<[u8; 32]> {
        self.remote_static
    }
}

/// Runs a two-message handshake between `initiator` and `responder` in
/// memory, with the given handshake payloads. Tests and vectors use it.
#[doc(hidden)]
pub fn run(
    mut initiator: Handshake,
    mut responder: Handshake,
    first: &[u8],
    second: &[u8],
) -> Result<(Session, Session, [Vec<u8>; 2])> {
    let m1 = initiator.write(first)?;
    if responder.read(&m1)? != first {
        return Err(Error::Malformed("handshake payload"));
    }
    let m2 = responder.write(second)?;
    if initiator.read(&m2)? != second {
        return Err(Error::Malformed("handshake payload"));
    }
    Ok((
        initiator.into_session()?,
        responder.into_session()?,
        [m1, m2],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_id() -> HostId {
        HostId("abcdefghijklmnopqrstuvwxyz".into())
    }

    #[test]
    fn pairing_reveals_the_controller_and_agrees_on_a_hash() {
        let host = NoiseKeypair::generate();
        let device = NoiseKeypair::generate();
        let secret = [9; 32];
        let (mut c, mut h, _) = run(
            Handshake::new(
                Side::PairController {
                    device: &device,
                    host_public: &host.public,
                    secret: &secret,
                },
                &host_id(),
            )
            .unwrap(),
            Handshake::new(
                Side::PairHost {
                    host: &host,
                    secret: &secret,
                },
                &host_id(),
            )
            .unwrap(),
            b"",
            b"",
        )
        .unwrap();
        assert_eq!(h.remote_static(), Some(device.public));
        assert_eq!(c.handshake_hash(), h.handshake_hash());
        let sealed = c.seal(b"pair me").unwrap();
        assert_eq!(h.open(&sealed).unwrap(), b"pair me");
    }

    #[test]
    fn pairing_fails_with_the_wrong_secret() {
        let host = NoiseKeypair::generate();
        let device = NoiseKeypair::generate();
        let result = run(
            Handshake::new(
                Side::PairController {
                    device: &device,
                    host_public: &host.public,
                    secret: &[1; 32],
                },
                &host_id(),
            )
            .unwrap(),
            Handshake::new(
                Side::PairHost {
                    host: &host,
                    secret: &[2; 32],
                },
                &host_id(),
            )
            .unwrap(),
            b"",
            b"",
        );
        assert!(result.is_err());
    }

    #[test]
    fn sessions_fail_for_an_unknown_device() {
        let host = NoiseKeypair::generate();
        let device = NoiseKeypair::generate();
        let stranger = NoiseKeypair::generate();
        let result = run(
            Handshake::new(
                Side::SessionController {
                    device: &stranger,
                    host_public: &host.public,
                },
                &host_id(),
            )
            .unwrap(),
            Handshake::new(
                Side::SessionHost {
                    host: &host,
                    device_public: &device.public,
                },
                &host_id(),
            )
            .unwrap(),
            b"",
            b"",
        );
        assert!(result.is_err());
    }

    #[test]
    fn sessions_are_bound_to_the_host_id() {
        let host = NoiseKeypair::generate();
        let device = NoiseKeypair::generate();
        let other = HostId("zzzzzzzzzzzzzzzzzzzzzzzzzz".into());
        let result = run(
            Handshake::new(
                Side::SessionController {
                    device: &device,
                    host_public: &host.public,
                },
                &host_id(),
            )
            .unwrap(),
            Handshake::new(
                Side::SessionHost {
                    host: &host,
                    device_public: &device.public,
                },
                &other,
            )
            .unwrap(),
            b"",
            b"",
        );
        assert!(result.is_err());
    }

    #[test]
    fn session_messages_go_both_ways_and_reject_tampering() {
        let host = NoiseKeypair::generate();
        let device = NoiseKeypair::generate();
        let (mut c, mut h, _) = run(
            Handshake::new(
                Side::SessionController {
                    device: &device,
                    host_public: &host.public,
                },
                &host_id(),
            )
            .unwrap(),
            Handshake::new(
                Side::SessionHost {
                    host: &host,
                    device_public: &device.public,
                },
                &host_id(),
            )
            .unwrap(),
            b"",
            b"",
        )
        .unwrap();
        let up = c.seal(b"up").unwrap();
        assert_eq!(h.open(&up).unwrap(), b"up");
        let down = h.seal(b"down").unwrap();
        assert_eq!(c.open(&down).unwrap(), b"down");
        let mut bad = c.seal(b"x").unwrap();
        bad[0] ^= 1;
        assert!(h.open(&bad).is_err());
        assert!(c.seal(&vec![0; MAX_PLAINTEXT + 1]).is_err());
    }
}
