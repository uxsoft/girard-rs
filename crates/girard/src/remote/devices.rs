//! The paired devices, in `~/.girard/remote/devices.json`. Their push keys
//! are in the keychain ([`super::keys`]), never here.

use std::path::PathBuf;

use anyhow::Result;
use remote_protocol::{
    relay::ClientMessage,
    relay::PendingPairing,
    rpc::{AttentionKind, Role},
};
use serde::{Deserialize, Serialize};

use crate::store;

pub fn path() -> PathBuf {
    store::data_dir().join("remote").join("devices.json")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairedDevice {
    pub device_id: String,
    pub name: String,
    /// `ios`, `macos`, … as the device said when pairing.
    #[serde(default)]
    pub platform: String,
    #[serde(with = "remote_protocol::b64_serde")]
    pub noise_public: [u8; 32],
    #[serde(with = "remote_protocol::b64_serde")]
    pub relay_public: [u8; 32],
    pub role: Role,
    /// Unix seconds.
    pub paired_at: i64,
    #[serde(default)]
    pub last_seen: Option<i64>,
    #[serde(default)]
    pub apns_token: Option<String>,
    /// The keychain account of its push key.
    pub push_key_id: String,
    /// Settings › Remote access's per-device switch: pushes go to it.
    #[serde(default = "yes")]
    pub push_enabled: bool,
    /// The device asked for a push when a turn finishes, too.
    #[serde(default)]
    pub push_finished: bool,
}

fn yes() -> bool {
    true
}

impl PairedDevice {
    /// Whether pushes go to it: it gave a token and its switch is on.
    pub fn takes_pushes(&self) -> bool {
        self.apns_token.is_some() && self.push_enabled
    }

    /// Whether a push about `kind` goes to it: a finished turn only when
    /// it asked for those too.
    pub fn takes(&self, kind: AttentionKind) -> bool {
        self.takes_pushes() && (kind != AttentionKind::Finished || self.push_finished)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Devices {
    #[serde(default)]
    pub devices: Vec<PairedDevice>,
}

impl Devices {
    /// The saved devices, or why the file couldn't be read (it is then never
    /// saved over).
    pub fn load() -> (Self, Option<String>) {
        match store::load_json::<Devices>(&path()) {
            Ok(devices) => (devices.unwrap_or_default(), None),
            Err(error) => (Devices::default(), Some(error)),
        }
    }

    /// Saves this, the `generation`th snapshot, unless a later one was
    /// already written: saves run off the UI thread and may finish out of
    /// order.
    pub fn save_as(&self, path: &std::path::Path, generation: u64) -> Result<()> {
        static WRITTEN: std::sync::Mutex<Vec<(PathBuf, u64)>> = std::sync::Mutex::new(Vec::new());
        let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        let ix = match written.iter().position(|(p, _)| p == path) {
            Some(ix) => ix,
            None => {
                written.push((path.to_path_buf(), 0));
                written.len() - 1
            }
        };
        if generation < written[ix].1 {
            return Ok(());
        }
        store::write_json(path, self)?;
        written[ix].1 = generation;
        Ok(())
    }

    pub fn get(&self, device_id: &str) -> Option<&PairedDevice> {
        self.devices.iter().find(|d| d.device_id == device_id)
    }

    pub fn find_by_relay(&self, relay_public: &[u8; 32]) -> Option<&PairedDevice> {
        self.devices
            .iter()
            .find(|d| &d.relay_public == relay_public)
    }

    /// Adds `device`, replacing one with the same id (a phone paired again).
    pub fn add(&mut self, device: PairedDevice) {
        self.devices.retain(|d| d.device_id != device.device_id);
        self.devices.push(device);
    }

    pub fn remove(&mut self, device_id: &str) -> Option<PairedDevice> {
        let ix = self.devices.iter().position(|d| d.device_id == device_id)?;
        Some(self.devices.remove(ix))
    }

    /// Whether the role changed.
    pub fn set_role(&mut self, device_id: &str, role: Role) -> bool {
        match self.devices.iter_mut().find(|d| d.device_id == device_id) {
            Some(d) if d.role != role => {
                d.role = role;
                true
            }
            _ => false,
        }
    }

    /// Sets or clears a device's APNs token, and whether finished turns
    /// push too; whether either changed.
    pub fn set_push(&mut self, device_id: &str, token: Option<String>, finished: bool) -> bool {
        match self.devices.iter_mut().find(|d| d.device_id == device_id) {
            Some(d) if d.apns_token != token || d.push_finished != finished => {
                d.apns_token = token;
                d.push_finished = finished;
                true
            }
            _ => false,
        }
    }

    /// Renames a device, as it asked with `device.rename`; whether it
    /// changed.
    pub fn rename(&mut self, device_id: &str, name: &str) -> bool {
        match self.devices.iter_mut().find(|d| d.device_id == device_id) {
            Some(d) if d.name != name => {
                d.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    /// The per-device push switch; whether it changed.
    pub fn set_push_enabled(&mut self, device_id: &str, on: bool) -> bool {
        match self.devices.iter_mut().find(|d| d.device_id == device_id) {
            Some(d) if d.push_enabled != on => {
                d.push_enabled = on;
                true
            }
            _ => false,
        }
    }

    pub fn touch(&mut self, device_id: &str, now: i64) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.device_id == device_id) {
            d.last_seen = Some(now);
        }
    }
}

/// The relay allow-list for these devices and the pending pairing, if any.
pub fn allow_message(devices: &Devices, pending: Option<PendingPairing>) -> ClientMessage {
    ClientMessage::Allow {
        devices: devices.devices.iter().map(|d| d.relay_public).collect(),
        pairing: pending.into_iter().collect(),
    }
}

/// The longest device name, in characters.
pub const MAX_DEVICE_NAME: usize = 64;

/// Characters a device name may not hold: control characters (newlines
/// among them) and bidirectional formatting, which could make a name span
/// lines in the device list and activity log, or read as another device's.
fn unsafe_in_name(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{2028}'
                | '\u{2029}'
        )
}

/// A name a device asked for with `device.rename`, trimmed; `None` when
/// it's empty, too long, or holds characters a name may not.
pub fn checked_name(name: &str) -> Option<&str> {
    let name = name.trim();
    let ok = !name.is_empty()
        && name.chars().count() <= MAX_DEVICE_NAME
        && !name.chars().any(unsafe_in_name);
    ok.then_some(name)
}

/// The name a pairing device sent, made safe to show: characters a name
/// may not hold are dropped, and it's trimmed and cut to length.
pub fn cleaned_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !unsafe_in_name(*c)).collect();
    let name: String = kept.trim().chars().take(MAX_DEVICE_NAME).collect();
    let name = name.trim_end();
    if name.is_empty() {
        "Device".into()
    } else {
        name.into()
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn names_with_line_breaks_or_direction_marks_are_refused() {
        assert_eq!(checked_name("  Kitchen iPad "), Some("Kitchen iPad"));
        assert_eq!(checked_name("Jan’s iPhone"), Some("Jan’s iPhone"));
        assert_eq!(checked_name("   "), None);
        assert_eq!(checked_name(&"x".repeat(65)), None);
        assert_eq!(checked_name("Mac\nRenamed · Jan's iPhone"), None);
        assert_eq!(checked_name("iPhone\u{202E}enohPi"), None);
        assert_eq!(checked_name("a\u{2066}b"), None);
    }

    #[test]
    fn a_pairing_name_is_cleaned() {
        assert_eq!(cleaned_name("Mac\nRenamed"), "MacRenamed");
        assert_eq!(cleaned_name(" \u{202E}\t"), "Device");
        assert_eq!(
            cleaned_name(&"y".repeat(80)).chars().count(),
            MAX_DEVICE_NAME
        );
    }
}
