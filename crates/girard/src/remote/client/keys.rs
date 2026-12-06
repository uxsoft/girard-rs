//! This computer's keys as a controller of other Girards: one Noise static
//! key and one relay key, the same for every computer it pairs with, like a
//! phone's (docs/remote-control.md, "Girard as a controller"). They are in
//! the keychain; every call here can block on an unlock prompt, so run it
//! off the UI thread.

use anyhow::{Context as _, Result};
use remote_protocol::{DeviceId, NoiseKeypair, RelayKey, b64, unb64_32};

/// The keychain service for the controller's keys.
pub fn service() -> String {
    format!("{}remote.controller", secrets::SERVICE_PREFIX)
}

const NOISE: &str = "noise";
const RELAY: &str = "relay";

#[derive(Clone)]
pub struct ControllerKeys {
    pub noise: NoiseKeypair,
    pub relay: RelayKey,
}

impl ControllerKeys {
    pub fn generate() -> Self {
        Self {
            noise: NoiseKeypair::generate(),
            relay: RelayKey::generate(),
        }
    }

    /// The id the computers it controls know it by.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn device_id(&self) -> DeviceId {
        DeviceId::from_relay_public(&self.relay.public())
    }
}

/// The controller's keys, made and saved the first time.
pub fn load_or_create() -> Result<ControllerKeys> {
    let service = service();
    let noise = load_key(&service, NOISE)?;
    let relay = load_key(&service, RELAY)?;
    match (noise, relay) {
        (Some(noise), Some(relay)) => {
            return Ok(ControllerKeys {
                noise: NoiseKeypair::from_private(noise),
                relay: RelayKey::from_seed(relay),
            });
        }
        (None, None) => {}
        // Making new ones would silently cut off every computer paired
        // with this one; say what is wrong instead.
        _ => anyhow::bail!(
            "One of the two remote-computers keys is missing from the keychain ({service}). \
             Remove the other one there to start over, then pair the computers again."
        ),
    }
    // Both anew: the computers it paired with know both halves.
    let keys = ControllerKeys::generate();
    secrets::save(&service, NOISE, &b64(&keys.noise.private))
        .context("saving the remote-computers key")?;
    secrets::save(&service, RELAY, &b64(&keys.relay.seed()))
        .context("saving the remote-computers key")?;
    Ok(keys)
}

fn load_key(service: &str, account: &str) -> Result<Option<[u8; 32]>> {
    let Some(text) = secrets::load(service, account)? else {
        return Ok(None);
    };
    unb64_32(text.trim(), "key")
        .map(Some)
        .with_context(|| format!("the keychain item {account} of {service} is damaged"))
}
