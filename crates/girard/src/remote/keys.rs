//! The host's two keys (docs/remote-control.md, "Keys and identity") and
//! each paired device's push key, all in the keychain. Every call here can
//! block on an unlock prompt: run it off the UI thread.

use anyhow::{Context as _, Result};
use remote_protocol::{HostId, NoiseKeypair, RelayKey};

use super::b64;

/// The keychain service for everything remote control keeps there.
pub fn service() -> String {
    format!("{}remote.host", secrets::SERVICE_PREFIX)
}

const NOISE: &str = "noise";
const RELAY: &str = "relay";

/// The host's Noise static key and relay key.
#[derive(Clone)]
pub struct HostKeys {
    pub noise: NoiseKeypair,
    pub relay: RelayKey,
}

impl HostKeys {
    pub fn generate() -> Self {
        Self {
            noise: NoiseKeypair::generate(),
            relay: RelayKey::generate(),
        }
    }

    pub fn host_id(&self) -> HostId {
        HostId::from_relay_public(&self.relay.public())
    }
}

/// The host's keys, made and saved the first time.
pub fn load_or_create() -> Result<HostKeys> {
    let service = service();
    let noise = load_key(&service, NOISE)?;
    let relay = load_key(&service, RELAY)?;
    if let (Some(noise), Some(relay)) = (noise, relay) {
        return Ok(HostKeys {
            noise: NoiseKeypair::from_private(noise),
            relay: RelayKey::from_seed(relay),
        });
    }
    // Both anew: a host id is derived from the relay key, and paired devices
    // know both halves, so replacing only one would strand them anyway.
    let keys = HostKeys::generate();
    secrets::save(&service, NOISE, &b64::encode(&keys.noise.private))
        .context("saving the remote-control key")?;
    secrets::save(&service, RELAY, &b64::encode(&keys.relay.seed()))
        .context("saving the remote-control key")?;
    Ok(keys)
}

fn push_account(device_id: &str) -> String {
    format!("push.{device_id}")
}

pub fn save_push_key(device_id: &str, key: &[u8; 32]) -> Result<()> {
    secrets::save(&service(), &push_account(device_id), &b64::encode(key))
        .context("saving the device's push key")
}

#[allow(dead_code)] // Read by push delivery (the API bridge ticket).
pub fn load_push_key(device_id: &str) -> Result<Option<[u8; 32]>> {
    load_key(&service(), &push_account(device_id))
}

pub fn clear_push_key(device_id: &str) -> Result<()> {
    secrets::clear(&service(), &push_account(device_id))
}

/// A fresh random push key.
pub fn new_push_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    getrandom::fill(&mut key).expect("the OS random number generator");
    key
}

fn load_key(service: &str, account: &str) -> Result<Option<[u8; 32]>> {
    let Some(text) = secrets::load(service, account)? else {
        return Ok(None);
    };
    b64::decode32(&text)
        .map(Some)
        .with_context(|| format!("the keychain item {account} of {service} is damaged"))
}
