//! Who is connected: each host's socket, allow-list and open channels.
//!
//! One lock over all hosts, held only for map updates and never across an
//! `.await`; sends go through each socket's bounded queue.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use axum::extract::ws::{Message, close_code};
use remote_protocol::{
    HostId,
    relay::{Peer, PendingPairing, RelayError, RelayMessage},
};

use crate::{RelayConfig, conn::Conn, limits::IpLimiter};

pub struct Relay {
    pub config: RelayConfig,
    pub ips: IpLimiter,
    hosts: Mutex<HashMap<HostId, HostEntry>>,
    generation: AtomicU64,
}

struct HostEntry {
    /// Tells this host socket apart from one that replaced it.
    generation: u64,
    conn: Conn,
    /// Whether the host has sent `Allow` yet; until then no one gets in.
    allowed: bool,
    devices: HashSet<[u8; 32]>,
    pairing: Vec<PendingPairing>,
    channels: HashMap<u32, Conn>,
    next_channel: u32,
}

impl HostEntry {
    /// Closes the host's controllers, as when it goes away.
    fn close_channels(&self) {
        for conn in self.channels.values() {
            conn.close(close_code::AWAY, "host gone");
        }
    }
}

/// A controller's channel on its host.
pub struct Channel {
    pub generation: u64,
    pub channel: u32,
    pub host: Conn,
}

impl Relay {
    pub fn new(config: RelayConfig) -> Self {
        Self {
            config,
            ips: IpLimiter::default(),
            hosts: Mutex::default(),
            generation: AtomicU64::new(1),
        }
    }

    fn hosts(&self) -> std::sync::MutexGuard<'_, HashMap<HostId, HostEntry>> {
        self.hosts.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers an authenticated host socket and returns its generation.
    /// One already connected for `id` is replaced: it and its controllers
    /// are closed.
    pub fn register_host(&self, id: &HostId, conn: Conn) -> Result<u64, RelayError> {
        let mut hosts = self.hosts();
        if !hosts.contains_key(id) && hosts.len() >= self.config.limits.max_hosts {
            return Err(RelayError::RateLimited);
        }
        let generation = self.generation.fetch_add(1, Ordering::Relaxed);
        let entry = HostEntry {
            generation,
            conn,
            allowed: false,
            devices: HashSet::new(),
            pairing: Vec::new(),
            channels: HashMap::new(),
            next_channel: 0,
        };
        if let Some(old) = hosts.insert(id.clone(), entry) {
            old.close_channels();
            old.conn.close(close_code::NORMAL, "replaced");
            tracing::info!(host = %crate::log::short_id(id.as_str()), "host replaced");
        }
        Ok(generation)
    }

    /// Forgets a host socket that has ended, unless it was already replaced,
    /// and closes its controllers.
    pub fn remove_host(&self, id: &HostId, generation: u64) {
        let mut hosts = self.hosts();
        if hosts.get(id).is_some_and(|e| e.generation == generation)
            && let Some(entry) = hosts.remove(id)
        {
            entry.close_channels();
        }
    }

    pub fn set_allow(
        &self,
        id: &HostId,
        generation: u64,
        devices: Vec<[u8; 32]>,
        pairing: Vec<PendingPairing>,
    ) {
        if let Some(entry) = self.hosts().get_mut(id)
            && entry.generation == generation
        {
            entry.allowed = true;
            entry.devices = devices.into_iter().collect();
            entry.pairing = pairing;
        }
    }

    /// Lets a controller through to `id` if its key is allowed or `token` is
    /// a live pairing token, which is then spent. Tells the host with
    /// `Opened`. Every refusal short of the channel limit is `unavailable`,
    /// whether the host is unknown, offline or doesn't allow this key.
    pub fn open_channel(
        &self,
        id: &HostId,
        relay_public: [u8; 32],
        token: Option<[u8; 32]>,
        now: i64,
        conn: Conn,
    ) -> Result<Channel, RelayError> {
        let mut hosts = self.hosts();
        let entry = hosts
            .get_mut(id)
            .filter(|e| e.allowed)
            .ok_or(RelayError::Unavailable)?;
        let pairing = if entry.devices.contains(&relay_public) {
            None
        } else {
            entry.pairing.retain(|p| p.expires_at > now);
            let at = token
                .and_then(|token| entry.pairing.iter().position(|p| p.token_hash == token))
                .ok_or(RelayError::Unavailable)?;
            Some(at)
        };
        if entry.channels.len() >= self.config.limits.max_channels_per_host {
            return Err(RelayError::RateLimited);
        }
        if let Some(at) = pairing {
            entry.pairing.remove(at);
        }
        let channel = loop {
            entry.next_channel = entry.next_channel.wrapping_add(1);
            if entry.next_channel != 0 && !entry.channels.contains_key(&entry.next_channel) {
                break entry.next_channel;
            }
        };
        entry.channels.insert(channel, conn);
        entry.conn.send_control(&RelayMessage::Opened {
            channel,
            peer: Peer {
                relay_public,
                pairing: pairing.is_some(),
            },
        });
        Ok(Channel {
            generation: entry.generation,
            channel,
            host: entry.conn.clone(),
        })
    }

    /// The controller on `channel` has gone: tells the host with `Closed`.
    pub fn close_channel(&self, id: &HostId, generation: u64, channel: u32) {
        let mut hosts = self.hosts();
        if let Some(entry) = hosts.get_mut(id)
            && entry.generation == generation
            && entry.channels.remove(&channel).is_some()
        {
            entry.conn.send_control(&RelayMessage::Closed { channel });
        }
    }

    /// The host asked to drop `channel`: closes the controller and confirms
    /// with `Closed`.
    pub fn host_close(&self, id: &HostId, generation: u64, channel: u32) {
        let mut hosts = self.hosts();
        if let Some(entry) = hosts.get_mut(id)
            && entry.generation == generation
            && let Some(conn) = entry.channels.remove(&channel)
        {
            conn.close(close_code::NORMAL, "closed by host");
            entry.conn.send_control(&RelayMessage::Closed { channel });
        }
    }

    /// Queues a host's message for the controller on `channel`. A channel
    /// that has just closed is skipped.
    pub fn to_controller(&self, id: &HostId, generation: u64, channel: u32, message: Message) {
        let conn = self
            .hosts()
            .get(id)
            .filter(|e| e.generation == generation)
            .and_then(|e| e.channels.get(&channel).cloned());
        if let Some(conn) = conn {
            conn.send(message);
        }
    }
}
