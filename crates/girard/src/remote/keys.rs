//! The host's two keys (docs/remote-control.md, "Keys and identity") and
//! each paired device's push key, all in the keychain. Every call here can
//! block on an unlock prompt: run it off the UI thread.

use anyhow::{Context as _, Result};
use remote_protocol::{DeviceId, HostId, NoiseKeypair, RelayKey, b64, unb64_32};

/// The keychain service for everything remote control keeps there.
pub fn service() -> String {
    format!("{}remote.host", secrets::SERVICE_PREFIX)
}

const NOISE: &str = "noise";
const RELAY: &str = "relay";

/// A Noise static key and a relay key: the host's, or this computer's as a
/// controller of other Girards.
#[derive(Clone)]
pub struct RemoteKeys {
    pub noise: NoiseKeypair,
    pub relay: RelayKey,
}

/// The host's keys.
pub type HostKeys = RemoteKeys;

impl RemoteKeys {
    pub fn generate() -> Self {
        Self {
            noise: NoiseKeypair::generate(),
            relay: RelayKey::generate(),
        }
    }

    /// The id a host is known by.
    pub fn host_id(&self) -> HostId {
        HostId::from_relay_public(&self.relay.public())
    }

    /// The id the computers a controller controls know it by.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn device_id(&self) -> DeviceId {
        DeviceId::from_relay_public(&self.relay.public())
    }
}

/// What to do when only one of the two keys is in the keychain.
pub(crate) enum OnePresent {
    /// Make both anew.
    Replace,
    /// Fail with this message, rather than cut off whoever is paired.
    Refuse(&'static str),
}

/// The keys kept under `service`, made and saved the first time; `what`
/// names them in errors.
pub(crate) fn load_or_create_in(
    service: &str,
    what: &str,
    one_present: OnePresent,
) -> Result<RemoteKeys> {
    let noise = load_key(service, NOISE)?;
    let relay = load_key(service, RELAY)?;
    match (noise, relay, one_present) {
        (Some(noise), Some(relay), _) => {
            return Ok(RemoteKeys {
                noise: NoiseKeypair::from_private(noise),
                relay: RelayKey::from_seed(relay),
            });
        }
        (Some(_), None, OnePresent::Refuse(why)) | (None, Some(_), OnePresent::Refuse(why)) => {
            anyhow::bail!("{why} ({service})")
        }
        _ => {}
    }
    // Both anew: an id is derived from the relay key, and paired peers know
    // both halves, so replacing only one would strand them anyway.
    let keys = RemoteKeys::generate();
    secrets::save(service, NOISE, &b64(&keys.noise.private))
        .with_context(|| format!("saving the {what} key"))?;
    secrets::save(service, RELAY, &b64(&keys.relay.seed()))
        .with_context(|| format!("saving the {what} key"))?;
    Ok(keys)
}

/// The host's keys, made and saved the first time.
pub fn load_or_create() -> Result<HostKeys> {
    load_or_create_in(&service(), "remote-control", OnePresent::Replace)
}

fn push_account(device_id: &str) -> String {
    format!("push.{device_id}")
}

pub fn save_push_key(device_id: &str, key: &[u8; 32]) -> Result<()> {
    secrets::save(&service(), &push_account(device_id), &b64(key))
        .context("saving the device's push key")
}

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
    unb64_32(text.trim(), "key")
        .map(Some)
        .with_context(|| format!("the keychain item {account} of {service} is damaged"))
}
