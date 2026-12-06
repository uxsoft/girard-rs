//! Girard as a controller of other Girards (docs/remote-control.md,
//! "Girard as a controller"): the computers this one paired with, one
//! session to each over the relay, and the transcripts open from them.
//! [`RemoteComputers`] is what the sidebar's Remote computers fold and a
//! remote session in the main pane show.

pub mod cards;
pub mod conn;
pub mod core;
pub mod dialogs;
pub mod hosts;
pub mod keys;
#[cfg(test)]
mod tests;
pub mod transcript;
pub mod view;

use std::collections::HashMap;

use futures::channel::oneshot;
use gpui_kit::*;
use remote_protocol::pairing::PairingOffer;
use remote_protocol::rpc::{
    self, Attention, Call, ErrorCode, ProjectSummary, Reply, Role, SessionSummary,
};
use tokio::sync::mpsc;

use super::RemoteResult;
use conn::{Command, ConnEvent, ConnStatus, PairEvent};
use hosts::{Hosts, PairedHost};
use keys::ControllerKeys;
use transcript::Window;

pub fn init(cx: &mut App) {
    computers(cx);
}

pub fn computers(cx: &mut App) -> Entity<RemoteComputers> {
    crate::hub::get_or_init(cx, |cx| cx.new(RemoteComputers::new))
}

/// One paired computer and what it last said.
pub struct Computer {
    pub host: PairedHost,
    pub status: ConnStatus,
    pub role: Role,
    pub projects: Vec<ProjectSummary>,
    pub sessions: Vec<SessionSummary>,
    pub attention: Vec<Attention>,
    commands: mpsc::UnboundedSender<Command>,
    _events: Task<()>,
}

impl Computer {
    pub fn is_online(&self) -> bool {
        self.status == ConnStatus::Online
    }

    /// Whether this computer may only watch it.
    pub fn watches_only(&self) -> bool {
        self.role != Role::Full
    }

    pub fn project_name(&self, project_id: Option<&str>) -> Option<&str> {
        let id = project_id?;
        self.projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.as_str())
    }

    /// Its sessions, newest first.
    pub fn sessions_by_recency(&self) -> Vec<&SessionSummary> {
        let mut sessions: Vec<&SessionSummary> = self.sessions.iter().collect();
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        sessions
    }
}

/// Where adding a computer is.
#[derive(Clone, Debug, PartialEq)]
pub enum PairState {
    Connecting,
    /// Waiting for the other computer to approve; the code to compare.
    Code(String),
    Paired {
        host_id: String,
    },
    Failed(String),
}

/// Which rows of a [`RemoteTranscript`] changed since its view last drew.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Change {
    #[default]
    None,
    /// Rows from this index in the window on.
    From(usize),
    /// Everything: a new first page, or an earlier page in front.
    Reset,
}

impl Change {
    fn from(self, ix: usize) -> Self {
        match self {
            Change::None => Change::From(ix),
            Change::From(was) => Change::From(was.min(ix)),
            Change::Reset => Change::Reset,
        }
    }
}

/// A remote session open in the main pane.
pub struct RemoteTranscript {
    pub host_id: String,
    pub session_id: String,
    pub summary: Option<SessionSummary>,
    pub window: Window,
    /// Subscribed and the first page arrived.
    pub loaded: bool,
    pub error: Option<String>,
    /// Loading an earlier page.
    pub loading_earlier: bool,
    pub change: Change,
}

impl RemoteTranscript {
    /// Row `ix` (the other computer's index) drew differently.
    pub fn mark(&mut self, ix: u32) {
        if let Some(at) = ix.checked_sub(self.window.first_ix) {
            self.change = self.change.from(at as usize);
        }
    }
}

/// How the sidebar names a harness.
pub fn harness_label(harness: &str) -> &str {
    match harness {
        "claude" => "Claude",
        "codex" => "Codex",
        "copilot" => "Copilot",
        other => other,
    }
}

pub struct RemoteComputers {
    keys: Option<ControllerKeys>,
    loading_keys: bool,
    hosts: Hosts,
    file_error: Option<String>,
    computers: Vec<Computer>,
    transcripts: HashMap<(String, String), WeakEntity<RemoteTranscript>>,
    pairing: Option<PairState>,
    pair_task: Option<tokio::task::JoinHandle<()>>,
    /// How this computer introduces itself.
    name: String,
    /// Tests start it with keys of their own and no saved computers.
    #[cfg(test)]
    offline: bool,
}

impl RemoteComputers {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let name = crate::remote::host::host_info().name;
        #[cfg(test)]
        let (hosts, file_error) = (Hosts::default(), None);
        #[cfg(not(test))]
        let (hosts, file_error) = Hosts::load();
        let mut this = Self {
            keys: None,
            loading_keys: false,
            hosts,
            file_error,
            computers: Vec::new(),
            transcripts: HashMap::new(),
            pairing: None,
            pair_task: None,
            name,
            #[cfg(test)]
            offline: true,
        };
        if !this.hosts.hosts.is_empty() {
            this.load_keys(cx, |_, _| {});
        }
        this
    }

    /// Starts with `keys` instead of the keychain's, as `name`.
    #[cfg(test)]
    pub fn use_keys_for_test(&mut self, keys: ControllerKeys, name: &str) {
        self.keys = Some(keys);
        self.name = name.to_string();
        self.offline = false;
    }

    /// A computer with a status and lists, without a connection, for
    /// previews.
    #[cfg(test)]
    pub fn preview_computer(
        &mut self,
        host: PairedHost,
        status: ConnStatus,
        projects: Vec<ProjectSummary>,
        sessions: Vec<SessionSummary>,
        attention: Vec<Attention>,
    ) {
        let (commands, _) = mpsc::unbounded_channel();
        self.computers.push(Computer {
            role: host.role,
            host,
            status,
            projects,
            sessions,
            attention,
            commands,
            _events: Task::ready(()),
        });
    }

    pub fn computers(&self) -> &[Computer] {
        &self.computers
    }

    pub fn computer(&self, host_id: &str) -> Option<&Computer> {
        self.computers.iter().find(|c| c.host.host_id == host_id)
    }

    pub fn file_error(&self) -> Option<&str> {
        self.file_error.as_deref()
    }

    pub fn pairing(&self) -> Option<&PairState> {
        self.pairing.as_ref()
    }

    /// How many sessions wait for the user on every computer.
    pub fn attention_count(&self) -> usize {
        self.computers.iter().map(|c| c.attention.len()).sum()
    }

    fn load_keys(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if self.keys.is_some() {
            then(self, cx);
            return;
        }
        if self.loading_keys {
            return;
        }
        self.loading_keys = true;
        let task = cx.background_spawn(async { keys::load_or_create() });
        cx.spawn(async move |this, cx| {
            let keys = task.await;
            this.update(cx, |this, cx| {
                this.loading_keys = false;
                match keys {
                    Ok(keys) => {
                        this.keys = Some(keys);
                        this.connect_all(cx);
                        then(this, cx);
                    }
                    Err(err) => {
                        tracing::warn!("remote: {err:#}");
                        this.file_error = Some(format!("{err:#}"));
                        if this.pairing.is_some() {
                            this.pairing = Some(PairState::Failed(format!("{err:#}")));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn connect_all(&mut self, cx: &mut Context<Self>) {
        let hosts = self.hosts.hosts.clone();
        for host in hosts {
            if self.computer(&host.host_id).is_none() {
                self.connect(host, cx);
            }
        }
    }

    fn connect(&mut self, host: PairedHost, cx: &mut Context<Self>) {
        let Some(keys) = self.keys.clone() else {
            return;
        };
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, mut events) = mpsc::unbounded_channel();
        crate::runtime::rt().spawn(conn::run(
            keys,
            host.clone(),
            self.name.clone(),
            command_rx,
            event_tx,
        ));
        let host_id = host.host_id.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update(cx, |this, cx| this.on_event(&host_id, event, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        self.computers.retain(|c| c.host.host_id != host.host_id);
        self.computers.push(Computer {
            role: host.role,
            host,
            status: ConnStatus::Connecting,
            projects: Vec::new(),
            sessions: Vec::new(),
            attention: Vec::new(),
            commands,
            _events: task,
        });
        cx.notify();
    }

    fn computer_mut(&mut self, host_id: &str) -> Option<&mut Computer> {
        self.computers
            .iter_mut()
            .find(|c| c.host.host_id == host_id)
    }

    fn on_event(&mut self, host_id: &str, event: ConnEvent, cx: &mut Context<Self>) {
        match event {
            ConnEvent::Status(status) => {
                if let Some(c) = self.computer_mut(host_id) {
                    c.status = status;
                }
            }
            ConnEvent::Welcome { role, host } => self.welcomed(host_id, role, host, cx),
            ConnEvent::Event(event) => self.on_remote_event(host_id, event, cx),
        }
        cx.notify();
    }

    fn welcomed(&mut self, host_id: &str, role: Role, info: rpc::PeerInfo, cx: &mut Context<Self>) {
        if let Some(c) = self.computer_mut(host_id) {
            c.role = role;
        }
        if let Some(saved) = self.hosts.get_mut(host_id) {
            saved.role = role;
            saved.version = info.version;
            saved.platform = info.platform;
            saved.last_seen = Some(crate::remote::host::unix_now());
            self.save_hosts(cx);
        }
        let host = host_id.to_string();
        let lists = [
            Call::ProjectsList,
            Call::SessionsList { project_id: None },
            Call::AttentionList,
        ];
        for call in lists {
            let reply = self.request(&host, call);
            let host = host.clone();
            cx.spawn(async move |this, cx| {
                let Ok(Ok(reply)) = reply.await else {
                    return;
                };
                this.update(cx, |this, cx| {
                    if let Some(c) = this.computer_mut(&host) {
                        match reply {
                            Reply::Projects { projects } => c.projects = projects,
                            Reply::Sessions { sessions } => c.sessions = sessions,
                            Reply::Attention { items } => c.attention = items,
                            _ => {}
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        // Whatever was open follows again.
        let open: Vec<Entity<RemoteTranscript>> = self
            .transcripts
            .iter()
            .filter(|((h, _), _)| h == host_id)
            .filter_map(|(_, t)| t.upgrade())
            .collect();
        for transcript in open {
            self.subscribe(&transcript, None, cx);
        }
    }

    fn on_remote_event(&mut self, host_id: &str, event: rpc::Event, cx: &mut Context<Self>) {
        match event {
            rpc::Event::ProjectsChanged { projects } => {
                if let Some(c) = self.computer_mut(host_id) {
                    c.projects = projects;
                }
            }
            rpc::Event::SessionChanged { session } => {
                if let Some(c) = self.computer_mut(host_id) {
                    match c.sessions.iter_mut().find(|s| s.id == session.id) {
                        Some(s) => *s = session.clone(),
                        None => c.sessions.push(session.clone()),
                    }
                }
                if let Some(t) = self.transcript(host_id, &session.id) {
                    t.update(cx, |t, cx| {
                        t.summary = Some(session);
                        cx.notify();
                    });
                }
            }
            rpc::Event::SessionRemoved { session_id } => {
                if let Some(c) = self.computer_mut(host_id) {
                    c.sessions.retain(|s| s.id != session_id);
                }
            }
            rpc::Event::AttentionChanged { items } => {
                if let Some(c) = self.computer_mut(host_id) {
                    c.attention = items;
                }
            }
            rpc::Event::Items {
                session_id,
                upserts,
                total,
            } => {
                if let Some(t) = self.transcript(host_id, &session_id) {
                    t.update(cx, |t, cx| {
                        let first = t.window.first_ix;
                        let lowest = upserts.iter().map(|u| u.ix).min();
                        let len = t.window.items.len() as u32;
                        t.window.apply(&upserts, total);
                        // A rewind redraws from where it cut.
                        let from = [lowest, total.filter(|t| *t < first + len)]
                            .into_iter()
                            .flatten()
                            .min();
                        if let Some(from) = from {
                            t.change = t.change.from(from.saturating_sub(first) as usize);
                        }
                        cx.notify();
                    });
                }
            }
            _ => {}
        }
    }

    fn transcript(&self, host_id: &str, session_id: &str) -> Option<Entity<RemoteTranscript>> {
        self.transcripts
            .get(&(host_id.to_string(), session_id.to_string()))
            .and_then(WeakEntity::upgrade)
    }

    /// Sends `call` to `host_id`; the answer, or why there is none.
    pub fn request(&self, host_id: &str, call: Call) -> oneshot::Receiver<RemoteResult> {
        let (reply, answer) = oneshot::channel();
        match self.computer(host_id) {
            Some(c) => {
                if let Err(mpsc::error::SendError(Command::Request { reply, .. })) =
                    c.commands.send(Command::Request { call, reply })
                {
                    let _ = reply.send(Err((ErrorCode::Unavailable, "Not connected.".into())));
                }
            }
            None => {
                let _ = reply.send(Err((
                    ErrorCode::NotFound,
                    "That computer isn't paired.".into(),
                )));
            }
        }
        answer
    }

    /// The transcript of `session_id` on `host_id`, subscribed to while
    /// anything holds it.
    pub fn open(
        &mut self,
        host_id: &str,
        session_id: &str,
        cx: &mut Context<Self>,
    ) -> Entity<RemoteTranscript> {
        if let Some(t) = self.transcript(host_id, session_id) {
            return t;
        }
        let summary = self
            .computer(host_id)
            .and_then(|c| c.sessions.iter().find(|s| s.id == session_id).cloned());
        let transcript = cx.new(|_| RemoteTranscript {
            host_id: host_id.to_string(),
            session_id: session_id.to_string(),
            summary,
            window: Window::default(),
            loaded: false,
            error: None,
            loading_earlier: false,
            change: Change::Reset,
        });
        let key = (host_id.to_string(), session_id.to_string());
        self.transcripts.insert(key.clone(), transcript.downgrade());
        // Unsubscribe once nothing shows it any more.
        let (host, session) = key;
        cx.observe_release(&transcript, move |this, _, cx| {
            this.transcripts.remove(&(host.clone(), session.clone()));
            drop(this.request(
                &host,
                Call::SessionUnsubscribe {
                    session_id: session.clone(),
                },
            ));
            cx.notify();
        })
        .detach();
        self.subscribe(&transcript, None, cx);
        transcript
    }

    /// Subscribes to the transcript: its latest page, or the page before
    /// `earlier_than` when loading more.
    fn subscribe(
        &mut self,
        transcript: &Entity<RemoteTranscript>,
        earlier_than: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        const PAGE: u32 = 200;
        let (host, session_id) = {
            let t = transcript.read(cx);
            (t.host_id.clone(), t.session_id.clone())
        };
        let (from_ix, limit) = match earlier_than {
            Some(first) => (Some(first.saturating_sub(PAGE)), Some(first.min(PAGE))),
            None => (None, Some(PAGE)),
        };
        let reply = self.request(
            &host,
            Call::SessionSubscribe {
                session_id,
                from_ix,
                limit,
            },
        );
        let transcript = transcript.downgrade();
        cx.spawn(async move |_, cx| {
            let result = reply.await;
            transcript
                .update(cx, |t, cx| {
                    t.loading_earlier = false;
                    match result {
                        Ok(Ok(Reply::Snapshot(snapshot))) => {
                            t.summary = Some(snapshot.session.clone());
                            if earlier_than.is_some() && t.loaded {
                                t.window.prepend(&snapshot);
                            } else {
                                t.window = Window::from_snapshot(&snapshot);
                            }
                            t.loaded = true;
                            t.error = None;
                            t.change = Change::Reset;
                        }
                        Ok(Ok(_)) => {}
                        Ok(Err((_, message))) => t.error = Some(message),
                        Err(_) => {}
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
    }

    /// Loads the page before what `transcript` shows.
    pub fn load_earlier(&mut self, transcript: &Entity<RemoteTranscript>, cx: &mut Context<Self>) {
        let first = {
            let t = transcript.read(cx);
            if t.loading_earlier || t.window.first_ix == 0 {
                return;
            }
            t.window.first_ix
        };
        transcript.update(cx, |t, _| t.loading_earlier = true);
        self.subscribe(transcript, Some(first), cx);
    }

    /// Pairs with the computer whose link is `uri`, introducing this one as
    /// `device_name`.
    pub fn pair(&mut self, uri: &str, device_name: String, cx: &mut Context<Self>) {
        let offer = match PairingOffer::parse(uri.trim(), crate::remote::host::unix_now()) {
            Ok(offer) => offer,
            Err(err) => {
                self.pairing = Some(PairState::Failed(offer_error(&err)));
                cx.notify();
                return;
            }
        };
        self.cancel_pairing(cx);
        self.pairing = Some(PairState::Connecting);
        cx.notify();
        self.load_keys(cx, move |this, cx| {
            this.start_pairing(offer, device_name, cx)
        });
    }

    fn start_pairing(&mut self, offer: PairingOffer, device_name: String, cx: &mut Context<Self>) {
        let Some(keys) = self.keys.clone() else {
            return;
        };
        if self.pairing != Some(PairState::Connecting) {
            return;
        }
        let (event_tx, mut events) = mpsc::unbounded_channel();
        let (done_tx, done) = oneshot::channel();
        self.pair_task = Some(crate::runtime::rt().spawn(async move {
            let result = conn::pair(keys, offer, device_name, event_tx).await;
            let _ = done_tx.send(result);
        }));
        cx.spawn(async move |this, cx| {
            while let Some(PairEvent::Code(code)) = events.recv().await {
                let still = this
                    .update(cx, |this, cx| {
                        if this.pairing == Some(PairState::Connecting) {
                            this.pairing = Some(PairState::Code(code));
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !still {
                    return;
                }
            }
            let Ok(result) = done.await else {
                return;
            };
            this.update(cx, |this, cx| this.paired(result, cx)).ok();
        })
        .detach();
    }

    fn paired(&mut self, result: Result<PairedHost, String>, cx: &mut Context<Self>) {
        self.pair_task = None;
        if !matches!(
            self.pairing,
            Some(PairState::Connecting | PairState::Code(_))
        ) {
            return;
        }
        match result {
            Ok(host) => {
                let host_id = host.host_id.clone();
                self.hosts.add(host);
                self.save_hosts(cx);
                if let Some(host) = self.hosts.get(&host_id).cloned() {
                    self.connect(host, cx);
                }
                self.pairing = Some(PairState::Paired { host_id });
            }
            Err(why) => self.pairing = Some(PairState::Failed(why)),
        }
        cx.notify();
    }

    /// Stops a pairing under way; the dialog closed.
    pub fn cancel_pairing(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = self.pair_task.take() {
            task.abort();
        }
        if self.pairing.take().is_some() {
            cx.notify();
        }
    }

    pub fn rename(&mut self, host_id: &str, name: String, cx: &mut Context<Self>) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        if let Some(h) = self.hosts.get_mut(host_id) {
            h.name = name.clone();
        }
        if let Some(c) = self.computer_mut(host_id) {
            c.host.name = name;
        }
        self.save_hosts(cx);
        cx.notify();
    }

    /// Stops controlling `host_id` and forgets it. The other computer keeps
    /// this one in its list until removed there.
    pub fn forget(&mut self, host_id: &str, cx: &mut Context<Self>) {
        if let Some(c) = self.computer(host_id) {
            let _ = c.commands.send(Command::Shutdown);
        }
        self.computers.retain(|c| c.host.host_id != host_id);
        self.transcripts.retain(|(h, _), _| h != host_id);
        self.hosts.remove(host_id);
        self.save_hosts(cx);
        cx.notify();
    }

    pub fn reconnect(&self, host_id: &str) {
        if let Some(c) = self.computer(host_id) {
            let _ = c.commands.send(Command::Reconnect);
        }
    }

    fn save_hosts(&self, cx: &mut Context<Self>) {
        if self.file_error.is_some() {
            return;
        }
        #[cfg(test)]
        if self.offline {
            return;
        }
        let hosts = self.hosts.clone();
        cx.background_spawn(async move {
            if let Err(err) = hosts.save() {
                tracing::warn!("remote: saving the computers: {err:#}");
            }
        })
        .detach();
    }
}

impl Drop for RemoteComputers {
    fn drop(&mut self) {
        for c in &self.computers {
            let _ = c.commands.send(Command::Shutdown);
        }
        if let Some(task) = self.pair_task.take() {
            task.abort();
        }
    }
}

fn offer_error(err: &remote_protocol::Error) -> String {
    match err {
        remote_protocol::Error::Expired => {
            "This link has expired. Make a new one on the other computer.".into()
        }
        _ => "That isn't a Girard pairing link. Copy it again from Settings › Remote access › \
              Pair a device on the other computer."
            .into(),
    }
}
