//! The pairing offer a host shows as a QR code, and what is derived from it.
//!
//! ```text
//! girard-pair:v1?relay=<url>&host=<host id>&hk=<host noise key>&hr=<host relay key>&s=<secret>&exp=<unix seconds>
//! ```
//!
//! Keys and the secret are base64url without padding; `relay` is
//! percent-encoded. The secret is the Noise pre-shared key, so it never goes
//! to the relay: the relay gets [`token_hash`] of it instead, which lets the
//! one scanning device through exactly once.

use sha2::{Digest as _, Sha256};

use crate::{Error, HostId, Result, b64, unb64_32};

pub const SCHEME: &str = "girard-pair";
/// How long an offer is valid.
pub const OFFER_TTL_SECS: i64 = 300;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingOffer {
    /// The relay's base URL, `wss://…`.
    pub relay: String,
    pub host: HostId,
    pub host_noise: [u8; 32],
    pub host_relay: [u8; 32],
    pub secret: [u8; 32],
    pub expires_at: i64,
}

impl PairingOffer {
    /// A fresh offer with a random secret, valid for [`OFFER_TTL_SECS`].
    pub fn new(relay: String, host_noise: [u8; 32], host_relay: [u8; 32], now: i64) -> Self {
        let mut secret = [0; 32];
        crate::random(&mut secret);
        Self {
            relay,
            host: HostId::from_relay_public(&host_relay),
            host_noise,
            host_relay,
            secret,
            expires_at: now + OFFER_TTL_SECS,
        }
    }

    pub fn to_uri(&self) -> String {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("relay", &self.relay)
            .append_pair("host", self.host.as_str())
            .append_pair("hk", &b64(&self.host_noise))
            .append_pair("hr", &b64(&self.host_relay))
            .append_pair("s", &b64(&self.secret))
            .append_pair("exp", &self.expires_at.to_string())
            .finish();
        format!("{SCHEME}:v1?{query}")
    }

    pub fn parse(uri: &str) -> Result<Self> {
        let query = uri
            .strip_prefix(SCHEME)
            .and_then(|rest| rest.strip_prefix(":v1?"))
            .ok_or(Error::Malformed("pairing URI"))?;
        let mut fields = std::collections::HashMap::new();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            fields.insert(key.into_owned(), value.into_owned());
        }
        let get = |key: &'static str| fields.get(key).ok_or(Error::Malformed(key));
        let relay = get("relay")?.clone();
        if !(relay.starts_with("wss://") || relay.starts_with("ws://")) {
            return Err(Error::Malformed("relay"));
        }
        let host_relay = unb64_32(get("hr")?, "hr")?;
        let host = HostId(get("host")?.clone());
        // The id is derived from the key, so a QR can't name one host and
        // carry another's key.
        if host != HostId::from_relay_public(&host_relay) {
            return Err(Error::Malformed("host"));
        }
        Ok(Self {
            relay,
            host,
            host_noise: unb64_32(get("hk")?, "hk")?,
            host_relay,
            secret: unb64_32(get("s")?, "s")?,
            expires_at: get("exp")?.parse().map_err(|_| Error::Malformed("exp"))?,
        })
    }

    pub fn token_hash(&self) -> [u8; 32] {
        token_hash(&self.secret)
    }
}

/// What the relay is told about a pairing secret:
/// `SHA-256("girard-pair-token/1" || secret)`.
pub fn token_hash(secret: &[u8; 32]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"girard-pair-token/1")
        .chain_update(secret)
        .finalize()
        .into()
}

/// The six digits both screens show while pairing, from the session's
/// handshake hash: the first four bytes of
/// `SHA-256("girard-pair-code/1" || hash)`, big-endian, modulo 10⁶.
pub fn confirmation_code(handshake_hash: &[u8; 32]) -> String {
    let digest = Sha256::new()
        .chain_update(b"girard-pair-code/1")
        .chain_update(handshake_hash)
        .finalize();
    let n = u32::from_be_bytes(digest[..4].try_into().unwrap()) % 1_000_000;
    format!("{n:06}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NoiseKeypair, RelayKey};

    fn offer() -> PairingOffer {
        let relay = RelayKey::from_seed([1; 32]);
        PairingOffer::new(
            "wss://relay.example.com/base?x=1&y=2".into(),
            NoiseKeypair::from_private([2; 32]).public,
            relay.public(),
            1_800_000_000,
        )
    }

    #[test]
    fn offers_round_trip_through_their_uri() {
        let offer = offer();
        assert_eq!(PairingOffer::parse(&offer.to_uri()).unwrap(), offer);
    }

    #[test]
    fn a_host_id_that_does_not_match_its_key_is_rejected() {
        let mut offer = offer();
        offer.host = HostId("aaaaaaaaaaaaaaaaaaaaaaaaaa".into());
        assert!(PairingOffer::parse(&offer.to_uri()).is_err());
    }

    #[test]
    fn non_websocket_relays_are_rejected() {
        let mut offer = offer();
        offer.relay = "https://relay.example.com".into();
        assert!(PairingOffer::parse(&offer.to_uri()).is_err());
    }

    #[test]
    fn codes_are_six_digits() {
        let code = confirmation_code(&[0; 32]);
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
        assert_ne!(code, confirmation_code(&[1; 32]));
    }
}
