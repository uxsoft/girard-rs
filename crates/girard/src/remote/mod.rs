//! Remote control's desktop host (docs/remote-control.md, "Desktop host"):
//! its keys, the relay connection, pairing, and the paired devices.
//! [`RemoteHub`] is what Settings › Remote access shows and changes; the
//! socket itself runs on the shared runtime ([`host::run`]).

pub mod audit;
pub mod client;
pub mod devices;
pub mod dialogs;
pub mod host;
pub mod keys;
pub mod mapping;
pub mod pairing;
pub mod push;
mod secure;
pub mod settings;
pub mod socket;
#[cfg(test)]
pub mod test_phone;
pub mod tunnel;

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use gpui_kit::*;
use remote_protocol::push::PushBody;
use remote_protocol::relay::ClientMessage;
use remote_protocol::rpc::{self, Call, ErrorCode, HostMessage, Reply, Response, Role};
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

/// A paired device with an open session, as the app sees a request's
/// sender.
#[derive(Clone, Debug, PartialEq)]
pub struct RemoteDevice {
    pub id: String,
    pub name: String,
    /// Its session on the relay socket.
    pub channel: u32,
    pub role: Role,
}

/// How the app answers a remote request.
pub type RemoteResult = Result<Reply, (ErrorCode, String)>;

/// One request for the app (`workspace/remote_peer.rs`), answered through
/// `reply`. The host already checked the device's role.
pub struct RemoteRequest {
    pub device: RemoteDevice,
    pub call: Call,
    pub reply: oneshot::Sender<RemoteResult>,
}

/// What the app hears from remote devices.
pub enum RemoteInbound {
    Request(RemoteRequest),
    /// A device's session ended.
    Closed {
        channel: u32,
    },
    /// The host stopped (paused, turned off, another relay): every
    /// device's session ended with it.
    Stopped,
}

pub type BridgeSender = futures::channel::mpsc::UnboundedSender<RemoteInbound>;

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
    /// Where requests go: the workspace that answers them.
    bridge: Option<BridgeSender>,
    /// Devices' connections to servers on this computer.
    tunnels: tunnel::Tunnels,
    /// When each device last opened a port, so the Activity tab has one
    /// entry for a page rather than one per connection.
    ports_opened: HashMap<(String, u16), i64>,
    /// Devices' push keys, read from the keychain when first needed.
    push_keys: HashMap<String, [u8; 32]>,
    /// The pushes being read from the keychain for, by device.
    waiting_for_key: HashMap<String, Vec<PushBody>>,
    /// The last push id given to the relay.
    last_push: u64,
    /// Pushes the relay hasn't answered: to which device and token.
    pushes: HashMap<u64, (String, String)>,
}

/// APNs reasons that mean the token will never work again.
const DEAD_TOKEN: &[&str] = &["BadDeviceToken", "Unregistered"];

pub fn init(cx: &mut App) {
    hub(cx);
    client::init(cx);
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
            bridge: None,
            tunnels: Default::default(),
            ports_opened: HashMap::new(),
            push_keys: HashMap::new(),
            waiting_for_key: HashMap::new(),
            last_push: 0,
            pushes: HashMap::new(),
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
            self.pushes.clear();
            self.online.clear();
            self.pairing = None;
            self.tunnels.clear();
            // Channel ids mean nothing once the socket is gone: the next
            // one may give a channel to another device.
            if let Some(bridge) = &self.bridge {
                let _ = bridge.unbounded_send(RemoteInbound::Stopped);
            }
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
        let (relay_url, devices) = (self.prefs.relay_url.clone(), self.devices.clone());
        self.start_host(cx, move |commands, events| {
            host::run(keys, relay_url, devices, commands, events)
        });
    }

    /// Spawns the socket task `run` makes on the shared runtime, and reads
    /// its events.
    fn start_host<F>(
        &mut self,
        cx: &mut Context<Self>,
        run: impl FnOnce(mpsc::UnboundedReceiver<Command>, mpsc::UnboundedSender<Event>) -> F,
    ) where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, mut events) = mpsc::unbounded_channel();
        crate::runtime::rt().spawn(run(command_rx, event_tx));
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
            Event::Status(status) => {
                // Results for a socket that is gone never come.
                if status != HostStatus::Connected {
                    self.pushes.clear();
                }
                self.status = status;
            }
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
            Event::ApproveRefused { device_id } => {
                self.push_keys.remove(&device_id);
                forget_push_key(device_id, cx);
            }
            Event::Seen { device_id, at } => {
                self.devices.touch(&device_id, at);
                if let Some(device) = self.devices.get(&device_id) {
                    let (id, name) = (device.device_id.clone(), device.name.clone());
                    self.log(&id, &name, "Connected", "");
                }
                self.save_devices(cx);
            }
            Event::Online(ids) => self.online = ids,
            Event::Request {
                channel,
                device_id,
                role,
                request,
            } => {
                let name = self
                    .devices
                    .get(&device_id)
                    .map(|d| d.name.clone())
                    .unwrap_or_default();
                let device = RemoteDevice {
                    id: device_id,
                    name,
                    channel,
                    role,
                };
                self.on_request(device, request, cx);
                return;
            }
            Event::Refused { device_id, method } => {
                if let Some(device) = self.devices.get(&device_id) {
                    let (id, name) = (device.device_id.clone(), device.name.clone());
                    self.log(&id, &name, &format!("Refused: {method}"), "Only watches");
                }
            }
            Event::Closed { channel } => {
                self.tunnels.close_channel(channel);
                if let Some(bridge) = &self.bridge {
                    let _ = bridge.unbounded_send(RemoteInbound::Closed { channel });
                }
                return;
            }
            Event::PushResult { id, ok, reason } => {
                self.push_result(id, ok, reason, cx);
                return;
            }
        }
        cx.notify();
    }

    /// Hands a request to the app and sends its answer back. A device's
    /// own push token is kept here, with the devices.
    fn on_request(&mut self, device: RemoteDevice, request: rpc::Request, cx: &mut Context<Self>) {
        let (id, channel) = (request.id, device.channel);
        if let Call::DeviceSetPush {
            apns_token,
            finished,
        } = request.call
        {
            let token = apns_token.filter(|t| !t.is_empty());
            let what = if token.is_some() {
                "Set push"
            } else {
                "Cleared push"
            };
            if self.devices.set_push(&device.id, token, finished) {
                self.log_action(&device, what, "", None, None);
                self.save_devices(cx);
            }
            self.respond(channel, Response::ok(id, Reply::Done));
            return;
        }
        if let Call::DeviceRename { name } = &request.call {
            let Some(name) = devices::checked_name(name) else {
                self.respond(
                    channel,
                    Response::error(
                        id,
                        ErrorCode::Invalid,
                        format!(
                            "A device name has 1 to {} characters, without line breaks or direction marks.",
                            devices::MAX_DEVICE_NAME
                        ),
                    ),
                );
                return;
            };
            if self.devices.rename(&device.id, name) {
                self.log_action(&device, "Renamed", name, None, None);
                self.save_devices(cx);
                cx.notify();
            }
            self.respond(channel, Response::ok(id, Reply::Done));
            return;
        }
        // A page's bytes don't need the workspace.
        match request.call {
            Call::TunnelWrite { id: tunnel, data } => {
                let answer = match self.tunnels.write(channel, tunnel, data) {
                    Ok(answer) => answer,
                    Err((code, message)) => {
                        self.respond(channel, Response::error(id, code, message));
                        return;
                    }
                };
                self.respond_later(channel, id, answer, cx);
                return;
            }
            Call::TunnelAck { id: tunnel, bytes } => {
                self.tunnels.ack(channel, tunnel, bytes);
                self.respond(channel, Response::ok(id, Reply::Done));
                return;
            }
            Call::TunnelClose { id: tunnel } => {
                self.tunnels.close(channel, tunnel);
                self.respond(channel, Response::ok(id, Reply::Done));
                return;
            }
            _ => {}
        }
        let Some(bridge) = &self.bridge else {
            self.respond(
                channel,
                Response::error(id, ErrorCode::Unavailable, "Girard isn't ready yet."),
            );
            return;
        };
        let (reply, answer) = oneshot::channel();
        let inbound = RemoteInbound::Request(RemoteRequest {
            device,
            call: request.call,
            reply,
        });
        if bridge.unbounded_send(inbound).is_err() {
            self.bridge = None;
            self.respond(
                channel,
                Response::error(id, ErrorCode::Unavailable, "Girard is closing."),
            );
            return;
        }
        self.respond_later(channel, id, answer, cx);
    }

    /// Answers request `id` once `answer` is in.
    fn respond_later(
        &self,
        channel: u32,
        id: u64,
        answer: oneshot::Receiver<RemoteResult>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let response = match answer.await {
                Ok(Ok(reply)) => Response::ok(id, reply),
                Ok(Err((code, message))) => Response::error(id, code, message),
                Err(_) => Response::error(id, ErrorCode::Internal, "The request was dropped."),
            };
            this.update(cx, |this, _| this.respond(channel, response))
                .ok();
        })
        .detach();
    }

    /// Connects `device` to `port` of this computer for `session`.
    pub fn open_tunnel(
        &mut self,
        device: &RemoteDevice,
        session: String,
        port: u16,
    ) -> oneshot::Receiver<RemoteResult> {
        /// Seconds without a connection after which a page counts as opened
        /// again.
        const SAME_PAGE: i64 = 600;
        let now = host::unix_now();
        let last = self.ports_opened.insert((device.id.clone(), port), now);
        if last.is_none_or(|last| now - last > SAME_PAGE) {
            let what = format!("localhost:{port}");
            self.log_action(device, "Opened a local server", &what, Some(session), None);
        }
        let channel = device.channel;
        let commands = self.host.as_ref().map(|host| host.commands.clone());
        let send = move |event| {
            if let Some(commands) = &commands {
                let _ = commands.send(Command::Send {
                    channel,
                    message: Box::new(HostMessage::Event(event)),
                });
            }
        };
        self.tunnels.open(channel, port, std::sync::Arc::new(send))
    }

    fn respond(&self, channel: u32, response: Response) {
        self.send(Command::Send {
            channel,
            message: Box::new(HostMessage::Response(response)),
        });
    }

    /// Where requests from devices go from now on.
    pub fn set_bridge(&mut self, bridge: BridgeSender) {
        self.bridge = Some(bridge);
    }

    /// An event for one device's session.
    pub fn send_event(&self, channel: u32, event: rpc::Event) {
        self.send(Command::Send {
            channel,
            message: Box::new(HostMessage::Event(event)),
        });
    }

    /// An event for every connected device.
    pub fn broadcast(&self, event: rpc::Event) {
        self.send(Command::Broadcast(Box::new(HostMessage::Event(event))));
    }

    /// Whether any device has a session open.
    pub fn any_online(&self) -> bool {
        !self.online.is_empty()
    }

    /// Whether a push could reach any device now: the relay is connected
    /// and some device takes pushes.
    pub fn wants_pushes(&self) -> bool {
        self.host.is_some()
            && self.status == HostStatus::Connected
            && self.devices.devices.iter().any(PairedDevice::takes_pushes)
    }

    /// Seals `body` for each device that takes it (but those in `skip`)
    /// and hands it to the relay. A finished turn goes only to devices that
    /// asked for it. Nothing is queued while the relay is away.
    pub fn push(&mut self, body: PushBody, skip: &[String], cx: &mut Context<Self>) {
        if !self.wants_pushes() {
            return;
        }
        let body = body.trimmed();
        let targets: Vec<String> = self
            .devices
            .devices
            .iter()
            .filter(|d| d.takes(body.kind) && !skip.contains(&d.device_id))
            .map(|d| d.device_id.clone())
            .collect();
        for device_id in targets {
            if self.push_keys.contains_key(&device_id) {
                self.send_push(&device_id, &body);
            } else {
                self.load_push_key(device_id, body.clone(), cx);
            }
        }
    }

    /// Reads `device_id`'s push key off the UI thread, then sends what
    /// waited for it.
    fn load_push_key(&mut self, device_id: String, body: PushBody, cx: &mut Context<Self>) {
        let waiting = self.waiting_for_key.entry(device_id.clone()).or_default();
        waiting.push(body);
        if waiting.len() > 1 {
            return;
        }
        let id = device_id.clone();
        let task = cx.background_spawn(async move { keys::load_push_key(&id) });
        cx.spawn(async move |this, cx| {
            let key = task.await;
            this.update(cx, |this, _| {
                // Revoked meanwhile: its pushes were dropped with it.
                let Some(bodies) = this.waiting_for_key.remove(&device_id) else {
                    return;
                };
                match key {
                    Ok(Some(key)) => {
                        // Paired again meanwhile: its new key is the one.
                        this.push_keys.entry(device_id.clone()).or_insert(key);
                        for body in &bodies {
                            this.send_push(&device_id, body);
                        }
                    }
                    Ok(None) => tracing::warn!("remote: a device has no push key"),
                    Err(err) => tracing::warn!("remote: {err:#}"),
                }
            })
            .ok();
        })
        .detach();
    }

    fn send_push(&mut self, device_id: &str, body: &PushBody) {
        let Some(key) = self.push_keys.get(device_id) else {
            return;
        };
        // While its key was read, the device may have gone, cleared its
        // token, or been switched off.
        let Some(token) = self
            .devices
            .get(device_id)
            .filter(|d| d.takes(body.kind))
            .and_then(|d| d.apns_token.clone())
        else {
            return;
        };
        let sealed = match remote_protocol::push::seal(key, body) {
            Ok(sealed) => sealed,
            Err(err) => {
                tracing::warn!("remote: sealing a push: {err}");
                return;
            }
        };
        self.last_push += 1;
        let id = self.last_push;
        self.pushes
            .insert(id, (device_id.to_string(), token.clone()));
        self.send(Command::Push(Box::new(ClientMessage::Push {
            id,
            apns_token: token,
            sealed,
            collapse_id: Some(body.session_id.clone()),
        })));
    }

    /// The relay's answer to a push: a token APNs says is dead is dropped,
    /// unless the device registered another since.
    fn push_result(&mut self, id: u64, ok: bool, reason: Option<String>, cx: &mut Context<Self>) {
        let Some((device_id, token)) = self.pushes.remove(&id) else {
            return;
        };
        if ok {
            return;
        }
        let reason = reason.unwrap_or_default();
        if !DEAD_TOKEN.contains(&reason.as_str()) {
            tracing::warn!("remote: a push wasn't delivered: {reason}");
            return;
        }
        let Some(device) = self.devices.get(&device_id) else {
            return;
        };
        if device.apns_token.as_deref() != Some(token.as_str()) {
            return;
        }
        let (name, finished) = (device.name.clone(), device.push_finished);
        self.devices.set_push(&device_id, None, finished);
        self.log(&device_id, &name, "Push token dropped", &reason);
        self.save_devices(cx);
        cx.notify();
    }

    /// Settings' per-device switch for pushes.
    pub fn set_push_enabled(&mut self, device_id: &str, on: bool, cx: &mut Context<Self>) {
        if self.devices.set_push_enabled(device_id, on) {
            self.save_devices(cx);
            cx.notify();
        }
    }

    /// Records what a device did, for the Activity tab.
    pub fn log_action(
        &mut self,
        device: &RemoteDevice,
        what: &str,
        detail: &str,
        session_id: Option<String>,
        ticket_id: Option<String>,
    ) {
        self.log_entry(ActivityEntry {
            at: host::unix_now(),
            device_id: device.id.clone(),
            device_name: device.name.clone(),
            what: what.into(),
            detail: detail.into(),
            session_id,
            ticket_id,
        });
    }

    fn log(&mut self, device_id: &str, name: &str, what: &str, detail: &str) {
        self.log_entry(ActivityEntry {
            at: host::unix_now(),
            device_id: device_id.into(),
            device_name: name.into(),
            what: what.into(),
            detail: detail.into(),
            ..Default::default()
        });
    }

    fn log_entry(&mut self, entry: ActivityEntry) {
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
                    Ok(()) if still_waiting => {
                        this.push_keys.insert(device_id.clone(), push_key);
                        this.send(Command::Approve {
                            device_id,
                            role,
                            push_key,
                        })
                    }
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
        self.push_keys.remove(device_id);
        self.waiting_for_key.remove(device_id);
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

    /// Runs the real host against the relay at `url` with `keys`, without
    /// saving settings or touching the keychain for its own keys.
    #[cfg(test)]
    pub fn start_with_relay(&mut self, keys: HostKeys, url: String, cx: &mut Context<Self>) {
        self.prefs.enabled = true;
        self.prefs.relay_url = url.clone();
        self.keys = Some(keys.clone());
        let devices = self.devices.clone();
        self.start_host(cx, move |commands, events| {
            host::run(keys, url, devices, commands, events)
        });
    }

    /// Runs the host over `stream`/`sink` in place of a relay socket, as
    /// a test's in-memory relay. Remote control counts as on.
    #[cfg(test)]
    pub fn start_with_transport<S, K>(
        &mut self,
        keys: HostKeys,
        stream: S,
        sink: K,
        cx: &mut Context<Self>,
    ) where
        S: futures::Stream<Item = Result<tokio_tungstenite::tungstenite::Message, String>>
            + Unpin
            + Send
            + 'static,
        K: futures::Sink<tokio_tungstenite::tungstenite::Message, Error = String>
            + Unpin
            + Send
            + 'static,
    {
        self.prefs.enabled = true;
        self.prefs.relay_url = "wss://relay.test".into();
        self.keys = Some(keys.clone());
        let devices = self.devices.clone();
        self.start_host(cx, move |mut commands, events| async move {
            let mut core =
                host::HostCore::new(keys, "wss://relay.test".into(), devices, host::host_info());
            let mut attempt = 0;
            host::serve(
                &mut core,
                stream,
                sink,
                &mut commands,
                &events,
                &mut attempt,
            )
            .await;
        });
    }

    #[cfg(test)]
    pub fn has_push_key(&self, device_id: &str) -> bool {
        self.push_keys.contains_key(device_id)
    }

    #[cfg(test)]
    pub fn set_push_key_for_test(&mut self, device_id: &str, key: [u8; 32]) {
        self.push_keys.insert(device_id.into(), key);
    }

    #[cfg(test)]
    pub fn set_devices_for_test(&mut self, devices: Vec<PairedDevice>) {
        self.devices = Devices { devices };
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
