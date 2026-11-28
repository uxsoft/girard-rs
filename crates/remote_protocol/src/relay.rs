//! What hosts and controllers say to the relay itself.
//!
//! Two WebSocket endpoints:
//!
//! * `GET /v1/host`: one socket per host. Controllers' sessions are
//!   multiplexed over it as binary frames of `channel (u32, big-endian) ||
//!   Noise message` ([`HostData`]), at most [`MAX_HOST_FRAME`] bytes.
//! * `GET /v1/connect/{host_id}`: one socket per controller session. Its
//!   binary frames are bare Noise messages, at most [`MAX_CONTROLLER_FRAME`].
//!
//! Text frames carry the JSON control messages below. The relay speaks
//! first with a [`Challenge`](RelayMessage::Challenge); the client answers
//! with an auth message signed over [`auth_message`]. Until then, and after
//! any refusal, the relay forwards nothing. A controller is let through
//! only if its relay key is on the host's allow-list or it presents a live
//! pairing token; otherwise it gets the same `unavailable` error as when
//! the host is offline, so the relay doesn't reveal which hosts exist.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{Error, HostId, Result, b64_serde, noise};

pub const HOST_PATH: &str = "/v1/host";
pub const CONNECT_PATH: &str = "/v1/connect/{host_id}";
/// The largest binary frame on `/v1/connect`: one Noise message.
pub const MAX_CONTROLLER_FRAME: usize = noise::MAX_MESSAGE;
/// The largest binary frame on `/v1/host`: a channel id and one Noise message.
pub const MAX_HOST_FRAME: usize = MAX_CONTROLLER_FRAME + 4;
/// The largest text frame either endpoint accepts.
pub const MAX_CONTROL: usize = 64 * 1024;

/// Which endpoint a signature is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthRole {
    Host,
    Controller,
}

/// The bytes an auth signature covers:
/// `"girard-relay-auth/1" || 0x00 || ("h" | "c") || nonce (32) || host id`.
/// For a controller, the host id is the host it asks for.
pub fn auth_message(role: AuthRole, nonce: &[u8; 32], host: &HostId) -> Vec<u8> {
    let role: &[u8] = match role {
        AuthRole::Host => b"h",
        AuthRole::Controller => b"c",
    };
    [
        b"girard-relay-auth/1".as_slice(),
        &[0],
        role,
        nonce,
        host.as_str().as_bytes(),
    ]
    .concat()
}

/// From the relay to a host or controller.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RelayMessage {
    Challenge {
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        nonce: [u8; 32],
        /// The relay's version, for diagnostics.
        relay: String,
    },
    /// Authentication succeeded; data may flow.
    Ready,
    /// To a host: a controller opened a session on `channel`.
    Opened { channel: u32, peer: Peer },
    /// To a host: that controller's socket closed.
    Closed { channel: u32 },
    /// The outcome of a [`ClientMessage::Push`].
    PushResult {
        id: u64,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// A refusal; the relay closes the socket after it.
    Error { code: RelayError, message: String },
    /// A message from a newer relay; ignore it.
    #[serde(other)]
    Unknown,
}

/// Who opened a channel, as far as the relay knows. The host must not trust
/// it beyond choosing which static key to expect: Noise decides.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Peer {
    /// The controller's relay public key.
    #[serde(with = "b64_serde")]
    #[schemars(with = "String")]
    pub relay_public: [u8; 32],
    /// Let through by a pairing token rather than the allow-list.
    pub pairing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RelayError {
    /// Unknown host, host offline, or a controller that isn't allowed.
    Unavailable,
    /// A bad signature or a malformed auth message.
    Unauthorized,
    /// Too many connections or messages.
    RateLimited,
    /// A frame over the limits, or a message out of place.
    Protocol,
    /// Push isn't configured on this relay.
    PushUnavailable,
    /// A code from a newer relay.
    #[serde(other)]
    Unknown,
}

/// From a host or controller to the relay.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// On `/v1/host`: signed over `auth_message(Host, nonce, own id)`.
    AuthHost {
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        relay_public: [u8; 32],
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        signature: [u8; 64],
    },
    /// On `/v1/connect/{host}`: signed over `auth_message(Controller, nonce, host)`.
    AuthController {
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        relay_public: [u8; 32],
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        signature: [u8; 64],
        /// `pairing::token_hash` of the scanned secret, when pairing.
        #[serde(default, skip_serializing_if = "Option::is_none", with = "opt_b64")]
        #[schemars(with = "Option<String>")]
        pairing_token: Option<[u8; 32]>,
    },
    /// Host only: replaces who may connect. Sent after `Ready` and whenever
    /// it changes; the relay keeps it in memory only.
    Allow {
        #[schemars(with = "Vec<String>")]
        #[serde(with = "vec_b64")]
        devices: Vec<[u8; 32]>,
        pairing: Vec<PendingPairing>,
    },
    /// Host only: closes a controller's socket.
    Close { channel: u32 },
    /// Host only: send a sealed push through APNs.
    Push {
        id: u64,
        /// The device's APNs token, hex.
        apns_token: String,
        /// `push::seal` output.
        #[serde(with = "b64_serde")]
        #[schemars(with = "String")]
        sealed: Vec<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        collapse_id: Option<String>,
    },
    /// A message from a newer client; the relay ignores it.
    #[serde(other)]
    Unknown,
}

/// A pairing token the relay accepts once, until `expires_at` (unix seconds).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PendingPairing {
    #[serde(with = "b64_serde")]
    #[schemars(with = "String")]
    pub token_hash: [u8; 32],
    pub expires_at: i64,
}

/// A binary frame on the host socket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostData {
    pub channel: u32,
    pub message: Vec<u8>,
}

impl HostData {
    pub fn encode(&self) -> Vec<u8> {
        [&self.channel.to_be_bytes()[..], &self.message].concat()
    }

    pub fn decode(frame: &[u8]) -> Result<Self> {
        if frame.len() < 4 || frame.len() > MAX_HOST_FRAME {
            return Err(Error::Malformed("host frame"));
        }
        let (channel, message) = frame.split_at(4);
        Ok(Self {
            channel: u32::from_be_bytes(channel.try_into().unwrap()),
            message: message.to_vec(),
        })
    }
}

mod opt_b64 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(value: &Option<[u8; 32]>, s: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(bytes) => s.serialize_str(&crate::b64(bytes)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<[u8; 32]>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|text| crate::unb64_32(&text, "base64").map_err(serde::de::Error::custom))
            .transpose()
    }
}

mod vec_b64 {
    use serde::{Deserialize, Deserializer, Serializer, ser::SerializeSeq as _};

    pub fn serialize<S: Serializer>(value: &[[u8; 32]], s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(value.len()))?;
        for bytes in value {
            seq.serialize_element(&crate::b64(bytes))?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<[u8; 32]>, D::Error> {
        Vec::<String>::deserialize(d)?
            .iter()
            .map(|text| crate::unb64_32(text, "base64").map_err(serde::de::Error::custom))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RelayKey, keys::verify};

    #[test]
    fn auth_signatures_are_bound_to_role_nonce_and_host() {
        let key = RelayKey::from_seed([4; 32]);
        let host = HostId::from_relay_public(&key.public());
        let message = auth_message(AuthRole::Host, &[1; 32], &host);
        let sig = key.sign(&message);
        verify(&key.public(), &message, &sig).unwrap();
        for other in [
            auth_message(AuthRole::Controller, &[1; 32], &host),
            auth_message(AuthRole::Host, &[2; 32], &host),
            auth_message(AuthRole::Host, &[1; 32], &HostId("x".into())),
        ] {
            assert!(verify(&key.public(), &other, &sig).is_err());
        }
    }

    #[test]
    fn control_messages_round_trip() {
        let messages = [
            ClientMessage::AuthController {
                relay_public: [1; 32],
                signature: [2; 64],
                pairing_token: Some([3; 32]),
            },
            ClientMessage::Allow {
                devices: vec![[4; 32]],
                pairing: vec![PendingPairing {
                    token_hash: [5; 32],
                    expires_at: 10,
                }],
            },
        ];
        for message in messages {
            let json = serde_json::to_string(&message).unwrap();
            assert_eq!(
                serde_json::from_str::<ClientMessage>(&json).unwrap(),
                message
            );
        }
    }

    #[test]
    fn a_controller_frame_fits_a_host_frame() {
        let largest = HostData {
            channel: 1,
            message: vec![0; MAX_CONTROLLER_FRAME],
        };
        assert_eq!(largest.encode().len(), MAX_HOST_FRAME);
        assert!(HostData::decode(&largest.encode()).is_ok());
        assert!(HostData::decode(&vec![0; MAX_HOST_FRAME + 1]).is_err());
    }

    #[test]
    fn newer_relay_messages_decode_as_unknown() {
        let ping: RelayMessage = serde_json::from_str(r#"{"type":"ping"}"#).unwrap();
        assert_eq!(ping, RelayMessage::Unknown);
        let error: RelayMessage =
            serde_json::from_str(r#"{"type":"error","code":"maintenance","message":"m"}"#).unwrap();
        assert!(matches!(
            error,
            RelayMessage::Error {
                code: RelayError::Unknown,
                ..
            }
        ));
        let client: ClientMessage = serde_json::from_str(r#"{"type":"stats"}"#).unwrap();
        assert_eq!(client, ClientMessage::Unknown);
    }

    #[test]
    fn host_frames_carry_their_channel() {
        let data = HostData {
            channel: 0x01020304,
            message: vec![9, 9],
        };
        assert_eq!(data.encode(), [1, 2, 3, 4, 9, 9]);
        assert_eq!(HostData::decode(&data.encode()).unwrap(), data);
        assert!(HostData::decode(&[1, 2]).is_err());
    }
}
