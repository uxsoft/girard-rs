//! The computers this one controls, in `~/.girard/remote/hosts.json`.

use std::path::PathBuf;

use anyhow::Result;
use remote_protocol::rpc::Role;
use serde::{Deserialize, Serialize};

use crate::store;

pub fn path() -> PathBuf {
    store::data_dir().join("remote").join("hosts.json")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairedHost {
    pub host_id: String,
    /// What the sidebar calls it: the computer's own name until renamed.
    pub name: String,
    /// `macos`, `linux`, `windows`, as it said when pairing.
    #[serde(default)]
    pub platform: String,
    /// Its Girard version when it last said hello.
    #[serde(default)]
    pub version: String,
    /// `wss://…`, the relay from its pairing link.
    pub relay_url: String,
    #[serde(with = "remote_protocol::b64_serde")]
    pub host_noise: [u8; 32],
    #[serde(with = "remote_protocol::b64_serde")]
    pub host_relay: [u8; 32],
    /// What it lets this computer do, as it last said.
    pub role: Role,
    /// Unix seconds.
    pub paired_at: i64,
    #[serde(default)]
    pub last_seen: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Hosts {
    #[serde(default)]
    pub hosts: Vec<PairedHost>,
}

impl Hosts {
    /// The saved computers, or why the file couldn't be read (it is then
    /// never saved over).
    pub fn load() -> (Self, Option<String>) {
        match store::load_json::<Hosts>(&path()) {
            Ok(hosts) => (hosts.unwrap_or_default(), None),
            Err(error) => (Hosts::default(), Some(error)),
        }
    }

    /// Saves this, the `generation`th snapshot, unless a later one was
    /// already written: saves run off the UI thread and may finish out of
    /// order. Saves to one path take turns.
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

    pub fn get(&self, host_id: &str) -> Option<&PairedHost> {
        self.hosts.iter().find(|h| h.host_id == host_id)
    }

    pub fn get_mut(&mut self, host_id: &str) -> Option<&mut PairedHost> {
        self.hosts.iter_mut().find(|h| h.host_id == host_id)
    }

    /// Adds `host`, replacing one with the same id (paired again) but
    /// keeping the name the user gave it.
    pub fn add(&mut self, mut host: PairedHost) {
        if let Some(old) = self.get(&host.host_id) {
            host.name = old.name.clone();
        }
        self.hosts.retain(|h| h.host_id != host.host_id);
        self.hosts.push(host);
    }

    pub fn remove(&mut self, host_id: &str) -> Option<PairedHost> {
        let ix = self.hosts.iter().position(|h| h.host_id == host_id)?;
        Some(self.hosts.remove(ix))
    }
}
