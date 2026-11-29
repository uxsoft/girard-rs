//! Remote control's desktop host (docs/remote-control.md, "Desktop host"):
//! its keys, the relay connection, pairing, and the paired devices.
//! [`RemoteHub`] is what Settings › Remote access shows and changes; the
//! socket itself runs on the shared runtime ([`host::run`]).

pub mod audit;
pub mod devices;
pub mod dialogs;
pub mod host;
pub mod keys;
pub mod pairing;
mod secure;
pub mod settings;

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use gpui_kit::*;
use remote_protocol::rpc::Role;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::store;
use audit::ActivityEntry;
use devices::{Devices, PairedDevice};
use host::{Command, Event, HostStatus};
use keys::HostKeys;
use pairing::{Outcome, PairingView};

/// Settings › Remote access's own settings, in `~/.girard/remote/remote.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemotePrefs {
    /// "Allow remote control"; off by default.
    pub enabled: bool,
    /// Disconnected until Resume, across restarts.
    pub paused: bool,
    /// `wss://…`; empty until the user sets one.
    pub relay_url: String,
}

fn prefs_path() -> PathBuf {
    store::data_dir().join("remote").join("remote.json")
}

struct Running {
    commands: mpsc::UnboundedSender<Command>,
    relay_url: String,
    _events: Task<()>,
}

pub struct RemoteHub {
    prefs: RemotePrefs,
    /// Why `remote.json` couldn't be read; it is then never saved over.
    prefs_error: Option<String>,
    devices: Devices,
    /// Why `devices.json` couldn't be read; it is then never saved over.
    devices_error: Option<String>,
    /// Why the last save of `devices.json` failed.
    save_error: Option<String>,
    /// Counts saves of `devices.json`, so an older one never lands last.
    saves: u64,
    /// The Activity tab's entries, read when Settings first shows them.
    activity: Option<Vec<ActivityEntry>>,
    loading_activity: bool,
    /// Entries logged while the file was being read.
    logged_while_loading: Vec<ActivityEntry>,
    /// The device whose push key is being saved for an approval.
    approving: Option<String>,
    status: HostStatus,
    pairing: Option<PairingView>,
    online: Vec<String>,
    keys: Option<HostKeys>,
    keys_error: Option<String>,
    loading_keys: bool,
    host: Option<Running>,
}

pub fn init(cx: &mut App) {
    hub(cx);
}

pub fn hub(cx: &mut App) -> Entity<RemoteHub> {
    crate::hub::get_or_init(cx, |cx| cx.new(RemoteHub::new))
}

/// The nav's status line, and whether it warns.
pub fn status(cx: &App) -> (String, bool) {
    match crate::hub::try_get::<RemoteHub>(cx) {
        Some(hub) => {
            let hub = hub.read(cx);
            (hub.status_word().to_string(), hub.error().is_some())
        }
        None => ("Off".into(), false),
    }
}

impl RemoteHub {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (prefs, prefs_error) = match store::load_json::<RemotePrefs>(&prefs_path()) {
            Ok(prefs) => (prefs.unwrap_or_default(), None),
            Err(error) => (RemotePrefs::default(), Some(error)),
        };
        let (devices, devices_error) = Devices::load();
        let mut this = Self {
            prefs,
            prefs_error,
            devices,
            devices_error,
            save_error: None,
            saves: 0,
            activity: None,
            loading_activity: false,
            logged_while_loading: Vec::new(),
            approving: None,
            status: HostStatus::Off,
            pairing: None,
            online: Vec::new(),
            keys: None,
            keys_error: None,
            loading_keys: false,
            host: None,
        };
        this.sync(cx);
        this
    }

    pub fn prefs(&self) -> &RemotePrefs {
        &self.prefs
    }

    pub fn devices(&self) -> &[PairedDevice] {
        &self.devices.devices
    }

    pub fn activity(&self) -> &[ActivityEntry] {
        self.activity.as_deref().unwrap_or_default()
    }

    /// Reads the activity log off the UI thread, once.
    pub fn load_activity(&mut self, cx: &mut Context<Self>) {
        if self.activity.is_some() || self.loading_activity {
            return;
        }
        self.loading_activity = true;
        let path = audit::path();
        let task = cx.background_spawn(async move { audit::load(&path, host::unix_now()) });
        cx.spawn(async move |this, cx| {
            let mut loaded = task.await;
            this.update(cx, |this, cx| {
                this.loading_activity = false;
                for entry in std::mem::take(&mut this.logged_while_loading) {
                    if !loaded.contains(&entry) {
                        audit::push(&mut loaded, entry);
                    }
                }
                this.activity = Some(loaded);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A settings file that can't be read, which Settings shows.
    pub fn file_error(&self) -> Option<&str> {
        self.prefs_error
            .as_deref()
            .or(self.devices_error.as_deref())
    }

    /// Whether Allow is saving the device's push key.
    pub fn approving(&self) -> bool {
        self.approving.is_some()
    }

    pub fn status(&self) -> &HostStatus {
        &self.status
    }

    pub fn pairing(&self) -> Option<&PairingView> {
        self.pairing.as_ref()
    }

    pub fn is_online(&self, device_id: &str) -> bool {
        self.online.iter().any(|id| id == device_id)
    }

    /// Why the host can't run, for the status line.
    pub fn error(&self) -> Option<&str> {
        if let Some(error) = self.keys_error.as_deref() {
            return Some(error);
        }
        if let Some(error) = self.file_error() {
            return Some(error);
        }
        if let Some(error) = self.save_error.as_deref() {
            return Some(error);
        }
        match &self.status {
            HostStatus::Error(error) if self.prefs.enabled => Some(error),
            _ => None,
        }
    }

    pub fn status_word(&self) -> &'static str {
        if !self.prefs.enabled {
            return "Off";
        }
        if self.prefs.relay_url.is_empty() {
            return "No relay set";
        }
        if self.prefs.paused {
            return "Paused";
        }
        if self.error().is_some() {
            return "Error";
        }
        match self.status {
            HostStatus::Connected => "Connected",
            _ => "Connecting…",
        }
    }

    /// The relay's host name, for the status line.
    pub fn relay_host(&self) -> Option<&str> {
        let url = self.prefs.relay_url.as_str();
        let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
        let host = rest.split(['/', '?']).next().unwrap_or(rest);
        (!host.is_empty()).then_some(host)
    }

    fn save_prefs(&self) -> Result<()> {
        if let Some(error) = &self.prefs_error {
            anyhow::bail!("{error}");
        }
        store::write_json(&prefs_path(), &self.prefs).context("saving the remote-access settings")
    }

    /// Saves `devices.json` off the UI thread; a failure shows in the status.
    fn save_devices(&mut self, cx: &mut Context<Self>) {
        if self.devices_error.is_some() {
            return;
        }
        self.saves += 1;
        let (devices, generation, path) = (self.devices.clone(), self.saves, devices::path());
        let task = cx.background_spawn(async move { devices.save_as(&path, generation) });
        cx.spawn(async move |this, cx| {
            let saved = task.await;
            this.update(cx, |this, cx| {
                match saved {
                    Ok(()) => this.save_error = None,
                    Err(err) => {
                        tracing::warn!("remote: saving the paired devices: {err:#}");
                        this.save_error =
                            Some(format!("Couldn't save the paired devices: {err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_enabled(&mut self, on: bool, cx: &mut Context<Self>) -> Result<()> {
        self.prefs.enabled = on;
        if !on {
            self.prefs.paused = false;
        }
        self.keys_error = None;
        self.sync(cx);
        cx.notify();
        self.save_prefs()
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) -> Result<()> {
        self.prefs.paused = paused;
        // Resuming tries the keychain again.
        self.keys_error = None;
        self.sync(cx);
        cx.notify();
        self.save_prefs()
    }

    /// A relay the user tested; also turns remote control on.
    pub fn set_relay(&mut self, url: String, cx: &mut Context<Self>) -> Result<()> {
        self.prefs.relay_url = url.trim().to_string();
        self.prefs.enabled = true;
        self.keys_error = None;
        self.sync(cx);
        cx.notify();
        self.save_prefs()
    }

    /// Starts, stops or restarts the host to match the settings.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let want = self.prefs.enabled
            && !self.prefs.paused
            && !self.prefs.relay_url.is_empty()
            && self.devices_error.is_none();
        if let Some(running) = &self.host
            && (!want || running.relay_url != self.prefs.relay_url)
        {
            let _ = running.commands.send(Command::Shutdown);
            self.host = None;
            self.online.clear();
            self.pairing = None;
        }
        if !want {
            self.status = if self.prefs.enabled && self.prefs.paused {
                HostStatus::Paused
            } else {
                HostStatus::Off
            };
            return;
        }
        if self.host.is_some() {
            return;
        }
        let Some(keys) = self.keys.clone() else {
            self.load_keys(cx);
            return;
        };
        self.status = HostStatus::Connecting;
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, mut events) = mpsc::unbounded_channel();
        crate::runtime::rt().spawn(host::run(
            keys,
            self.prefs.relay_url.clone(),
            self.devices.clone(),
            command_rx,
            event_tx,
        ));
        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.on_event(event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.host = Some(Running {
            commands,
            relay_url: self.prefs.relay_url.clone(),
            _events: task,
        });
    }

    fn load_keys(&mut self, cx: &mut Context<Self>) {
        if self.loading_keys {
            return;
        }
        self.loading_keys = true;
        self.status = HostStatus::Connecting;
        let task = cx.background_spawn(async { keys::load_or_create() });
        cx.spawn(async move |this, cx| {
            let keys = task.await;
            this.update(cx, |this, cx| {
                this.loading_keys = false;
                match keys {
                    Ok(keys) => {
                        this.keys = Some(keys);
                        this.keys_error = None;
                        this.sync(cx);
                    }
                    Err(err) => {
                        tracing::warn!("remote: {err:#}");
                        this.keys_error = Some(format!("{err:#}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn send(&self, command: Command) {
        if let Some(host) = &self.host {
            let _ = host.commands.send(command);
        }
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(status) => self.status = status,
            Event::Pairing(view) => self.pairing = view,
            Event::Paired(device) => {
                self.log(
                    &device.device_id,
                    &device.name,
                    "Paired",
                    role_label(device.role),
                );
                self.devices.add(device);
                self.save_devices(cx);
            }
            Event::ApproveRefused { device_id } => forget_push_key(device_id, cx),
            Event::Seen { device_id, at } => {
                self.devices.touch(&device_id, at);
                if let Some(device) = self.devices.get(&device_id) {
                    let (id, name) = (device.device_id.clone(), device.name.clone());
                    self.log(&id, &name, "Connected", "");
                }
                self.save_devices(cx);
            }
            Event::Online(ids) => self.online = ids,
        }
        cx.notify();
    }

    fn log(&mut self, device_id: &str, name: &str, what: &str, detail: &str) {
        let entry = ActivityEntry {
            at: host::unix_now(),
            device_id: device_id.into(),
            device_name: name.into(),
            what: what.into(),
            detail: detail.into(),
        };
        let (line, path) = (entry.clone(), audit::path());
        crate::runtime::rt().spawn_blocking(move || audit::append(&path, &line));
        match &mut self.activity {
            Some(activity) => audit::push(activity, entry),
            None if self.loading_activity => self.logged_while_loading.push(entry),
            // Read with the rest when Settings shows it.
            None => {}
        }
    }

    pub fn can_pair(&self) -> bool {
        self.status == HostStatus::Connected
    }

    pub fn start_pairing(&mut self, cx: &mut Context<Self>) {
        self.pairing = None;
        self.send(Command::StartPairing);
        cx.notify();
    }

    pub fn cancel_pairing(&mut self, cx: &mut Context<Self>) {
        self.send(Command::CancelPairing);
        self.pairing = None;
        cx.notify();
    }

    /// Lets the waiting device in: its push key goes to the keychain first.
    pub fn approve(&mut self, role: Role, cx: &mut Context<Self>) {
        if self.approving.is_some() {
            return;
        }
        let Some(PairingView::Approve { device_id, .. }) = self.pairing.clone() else {
            return;
        };
        self.approving = Some(device_id.clone());
        let push_key = keys::new_push_key();
        let id = device_id.clone();
        let task = cx.background_spawn(async move { keys::save_push_key(&id, &push_key) });
        cx.spawn(async move |this, cx| {
            let saved = task.await;
            this.update(cx, |this, cx| {
                this.approving = None;
                // The dialog may have closed, or the device left, meanwhile.
                let still_waiting = matches!(
                    &this.pairing,
                    Some(PairingView::Approve { device_id: waiting, .. }) if *waiting == device_id
                );
                match saved {
                    Ok(()) if still_waiting => this.send(Command::Approve {
                        device_id,
                        role,
                        push_key,
                    }),
                    Ok(()) => forget_push_key(device_id, cx),
                    Err(err) => {
                        tracing::warn!("remote: {err:#}");
                        if still_waiting {
                            this.send(Command::Decline);
                            this.pairing =
                                Some(PairingView::Finished(Outcome::Failed(format!("{err:#}"))));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn decline(&mut self, cx: &mut Context<Self>) {
        if let Some(PairingView::Approve {
            device_id, name, ..
        }) = self.pairing.clone()
        {
            self.log(&device_id, &name, "Declined", "");
        }
        self.send(Command::Decline);
        self.pairing = Some(PairingView::Finished(Outcome::Declined));
        cx.notify();
    }

    /// Removes the device: off the allow-list, its channels closed, its push
    /// key deleted.
    pub fn revoke(&mut self, device_id: &str, cx: &mut Context<Self>) {
        let Some(device) = self.devices.remove(device_id) else {
            return;
        };
        self.log(&device.device_id, &device.name, "Revoked", "");
        self.send(Command::SetDevices(self.devices.clone()));
        forget_push_key(device.device_id.clone(), cx);
        self.online.retain(|online| online != device_id);
        self.save_devices(cx);
        cx.notify();
    }

    pub fn set_role(&mut self, device_id: &str, role: Role, cx: &mut Context<Self>) {
        if !self.devices.set_role(device_id, role) {
            return;
        }
        if let Some(device) = self.devices.get(device_id) {
            let (id, name) = (device.device_id.clone(), device.name.clone());
            self.log(&id, &name, "Role changed", role_label(role));
        }
        self.send(Command::SetDevices(self.devices.clone()));
        self.save_devices(cx);
        cx.notify();
    }

    #[cfg(test)]
    pub fn preview(
        &mut self,
        prefs: RemotePrefs,
        status: HostStatus,
        devices: Vec<PairedDevice>,
        online: Vec<String>,
        activity: Vec<ActivityEntry>,
        pairing: Option<PairingView>,
    ) {
        self.prefs = prefs;
        self.status = status;
        self.devices = Devices { devices };
        self.online = online;
        self.activity = Some(activity);
        self.pairing = pairing;
    }

    #[cfg(test)]
    pub fn preview_pairing(&mut self, pairing: Option<PairingView>) {
        self.pairing = pairing;
    }

    /// A command sender the test reads, standing in for the socket task.
    #[cfg(test)]
    pub fn preview_host(&mut self, cx: &mut Context<Self>) -> mpsc::UnboundedReceiver<Command> {
        let (commands, rx) = mpsc::unbounded_channel();
        self.host = Some(Running {
            commands,
            relay_url: self.prefs.relay_url.clone(),
            _events: Task::ready(()),
        });
        let _ = cx;
        rx
    }
}

/// Deletes a push key nobody will use, off the UI thread.
fn forget_push_key(device_id: String, cx: &mut App) {
    cx.background_spawn(async move {
        if let Err(err) = keys::clear_push_key(&device_id) {
            tracing::warn!("remote: {err:#}");
        }
    })
    .detach();
}

pub fn role_label(role: Role) -> &'static str {
    match role {
        Role::Full => "Control",
        Role::View | Role::Unknown => "Only watch",
    }
}

#[cfg(test)]
mod tests;
