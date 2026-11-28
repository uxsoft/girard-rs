//! The two keys every host and controller holds, and the ids made from them.
//!
//! * The Noise static key (X25519) is the end-to-end identity. Only the
//!   other end of a pairing knows it; the relay never sees it.
//! * The relay key (Ed25519) only proves to the relay that a socket belongs
//!   to a host or an allowed device. Its public half names the party there.

use ed25519_dalek::{Signer as _, Verifier as _};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{Error, Result};

/// An X25519 key pair for Noise.
#[derive(Clone)]
pub struct NoiseKeypair {
    pub private: [u8; 32],
    pub public: [u8; 32],
}

impl NoiseKeypair {
    pub fn generate() -> Self {
        let mut private = [0; 32];
        crate::random(&mut private);
        Self::from_private(private)
    }

    pub fn from_private(private: [u8; 32]) -> Self {
        let secret = x25519_dalek::StaticSecret::from(private);
        let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
        Self { private, public }
    }
}

impl std::fmt::Debug for NoiseKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoiseKeypair")
            .field("public", &crate::b64(&self.public))
            .finish()
    }
}

/// An Ed25519 key that signs the relay's challenges.
#[derive(Clone)]
pub struct RelayKey(ed25519_dalek::SigningKey);

impl RelayKey {
    pub fn generate() -> Self {
        let mut seed = [0; 32];
        crate::random(&mut seed);
        Self::from_seed(seed)
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(ed25519_dalek::SigningKey::from_bytes(&seed))
    }

    pub fn seed(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message).to_bytes()
    }
}

impl std::fmt::Debug for RelayKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RelayKey")
            .field("public", &crate::b64(&self.public()))
            .finish()
    }
}

/// Checks an Ed25519 signature made by [`RelayKey::sign`].
pub fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> Result<()> {
    let key = ed25519_dalek::VerifyingKey::from_bytes(public).map_err(|_| Error::Signature)?;
    key.verify(message, &ed25519_dalek::Signature::from_bytes(signature))
        .map_err(|_| Error::Signature)
}

/// The 26-character id the relay knows a party by: lowercase base32 of the
/// first 16 bytes of `SHA-256("girard-id/1" || relay public key)`.
fn id_of(relay_public: &[u8; 32]) -> String {
    let digest = Sha256::new()
        .chain_update(b"girard-id/1")
        .chain_update(relay_public)
        .finalize();
    data_encoding::BASE32_NOPAD
        .encode(&digest[..16])
        .to_ascii_lowercase()
}

macro_rules! id_type {
    ($name:ident, $doc:literal) => {
        #[doc = $doc]
        #[derive(
            Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
        )]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn from_relay_public(relay_public: &[u8; 32]) -> Self {
                Self(id_of(relay_public))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(
    HostId,
    "A Girard host, as the relay and its devices know it."
);
id_type!(DeviceId, "A paired controller device.");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_26_lowercase_base32_characters() {
        let id = HostId::from_relay_public(&RelayKey::from_seed([7; 32]).public());
        assert_eq!(id.0.len(), 26);
        assert!(
            id.0.chars()
                .all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c))
        );
    }

    #[test]
    fn signatures_verify_only_for_their_message() {
        let key = RelayKey::from_seed([1; 32]);
        let sig = key.sign(b"hello");
        verify(&key.public(), b"hello", &sig).unwrap();
        assert!(verify(&key.public(), b"hullo", &sig).is_err());
    }

    #[test]
    fn noise_public_key_follows_from_the_private_key() {
        let a = NoiseKeypair::from_private([3; 32]);
        let b = NoiseKeypair::from_private([3; 32]);
        assert_eq!(a.public, b.public);
        assert_ne!(a.public, [3; 32]);
    }
}
