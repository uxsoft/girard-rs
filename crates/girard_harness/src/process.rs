//! The session as Girard holds it: [`GirardProcess`] answers Girard's calls
//! at once, from the UI thread, by changing [`Shared`] state the agent reads
//! between steps, or by handing the agent a [`Command`].

use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use agent_core::{
    AgentProcess, Attachment, BackgroundTask, ContextUsage, ElicitationAction, Event,
    PermissionDecision,
};
use futures::channel::mpsc::UnboundedSender;
use serde_json::Value;
use tokio::sync::{Notify, oneshot};

/// A message from the user, or one the harness makes for itself.
#[derive(Clone, Debug, PartialEq)]
pub struct UserInput {
    pub text: String,
    pub attachments: Vec<Attachment>,
}

/// What the agent's actor is asked to do.
#[derive(Debug)]
pub enum Command {
    /// Start a turn with this message; the token is the one Stop cancels
    /// while it runs.
    Send(UserInput, CancelToken),
    /// A background task ended while no turn ran: act on it.
    BackgroundDone(CancelToken),
    /// End the session.
    Kill,
}

/// Cancels a turn: the agent checks it between steps and waits on it
/// alongside every long one.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<(AtomicBool, Notify)>);

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CancelToken(cancelled: {})", self.is_cancelled())
    }
}

impl CancelToken {
    pub fn cancel(&self) {
        self.0.0.store(true, Ordering::SeqCst);
        self.0.1.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.0.load(Ordering::SeqCst)
    }

    /// Resolves once cancelled.
    pub async fn cancelled(&self) {
        loop {
            let notified = self.0.1.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Settings Girard changes while the session runs; read at each request.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub model: String,
    pub effort: Option<String>,
    pub mode: String,
}

/// Whether a turn runs, and the messages steered into it.
#[derive(Default)]
pub struct Gate {
    pub running: bool,
    pub steered: VecDeque<UserInput>,
    /// Background tasks that ended, for the agent to hear about.
    pub notices: VecDeque<String>,
}

/// What the agent and Girard's calls share.
/// An MCP server's question, waiting for the user's answer.
pub type ElicitationReply = oneshot::Sender<(ElicitationAction, Option<Value>)>;

pub struct Shared {
    pub events: UnboundedSender<Event>,
    pub commands: tokio::sync::mpsc::UnboundedSender<Command>,
    pub gate: Mutex<Gate>,
    pub cancel: Mutex<CancelToken>,
    pub live: Mutex<Live>,
    /// Questions waiting for Girard's answer, by request id.
    pub permissions: Mutex<HashMap<String, oneshot::Sender<PermissionDecision>>>,
    pub elicitations: Mutex<HashMap<String, ElicitationReply>>,
    /// The latest context breakdown.
    pub context: Mutex<Option<ContextUsage>>,
    /// Background tasks running, and how to stop each.
    pub background: Mutex<Vec<(BackgroundTask, CancelToken)>>,
    pub ended: AtomicBool,
    pub actor_done: AtomicBool,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    pub fn emit(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    pub fn live(&self) -> Live {
        lock(&self.live).clone()
    }

    pub fn set_live(&self, f: impl FnOnce(&mut Live)) {
        f(&mut lock(&self.live));
    }

    pub fn gate(&self) -> std::sync::MutexGuard<'_, Gate> {
        lock(&self.gate)
    }

    /// The token Stop cancels: the running turn's, or, before it begins,
    /// that of the turn just asked for.
    pub fn turn_token(&self) -> CancelToken {
        lock(&self.cancel).clone()
    }

    /// Makes `token`, of the command the agent starts, the one Stop cancels.
    pub fn install(&self, token: &CancelToken) {
        *lock(&self.cancel) = token.clone();
    }

    /// Asks the agent for a turn, with a token of its own. `now`, when no
    /// turn runs, makes it the one Stop cancels at once, so a Stop pressed
    /// before the turn begins still stops it; otherwise the running turn
    /// keeps its own, and the agent installs this one when it starts.
    pub fn dispatch(&self, now: bool, make: impl FnOnce(CancelToken) -> Command) {
        let token = CancelToken::default();
        if now {
            self.install(&token);
        }
        let _ = self.commands.send(make(token));
    }

    pub fn cancel_turn(&self) {
        lock(&self.cancel).cancel();
    }

    pub fn wait_permission(&self, id: &str) -> oneshot::Receiver<PermissionDecision> {
        let (tx, rx) = oneshot::channel();
        lock(&self.permissions).insert(id.to_string(), tx);
        rx
    }

    pub fn forget_permission(&self, id: &str) {
        lock(&self.permissions).remove(id);
    }

    pub fn wait_elicitation(
        &self,
        id: &str,
    ) -> oneshot::Receiver<(ElicitationAction, Option<Value>)> {
        let (tx, rx) = oneshot::channel();
        lock(&self.elicitations).insert(id.to_string(), tx);
        rx
    }

    pub fn set_context(&self, usage: ContextUsage) {
        *lock(&self.context) = Some(usage.clone());
        self.emit(Event::ContextUsage(usage));
    }

    pub fn add_background(&self, task: BackgroundTask, token: CancelToken) {
        let mut tasks = lock(&self.background);
        tasks.push((task, token));
        self.emit(Event::BackgroundTasks(
            tasks.iter().map(|(t, _)| t.clone()).collect(),
        ));
    }

    /// Takes `id` off the running tasks; its description, if it was one.
    pub fn end_background(&self, id: &str) -> Option<BackgroundTask> {
        let mut tasks = lock(&self.background);
        let ix = tasks.iter().position(|(t, _)| t.id == id)?;
        let (task, _) = tasks.remove(ix);
        self.emit(Event::BackgroundTasks(
            tasks.iter().map(|(t, _)| t.clone()).collect(),
        ));
        Some(task)
    }

    pub fn stop_background(&self, ids: &[String]) {
        for (task, token) in lock(&self.background).iter() {
            if ids.contains(&task.id) {
                token.cancel();
            }
        }
    }

    /// Hands a background task's end to the agent: into the running turn,
    /// or a turn of its own.
    pub fn notify(&self, notice: String) {
        let mut gate = self.gate();
        gate.notices.push_back(notice);
        if !gate.running {
            gate.running = true;
            drop(gate);
            self.dispatch(true, Command::BackgroundDone);
        }
    }
}

/// Girard's handle on a session of its own harness.
pub struct GirardProcess {
    pub shared: Arc<Shared>,
}

impl GirardProcess {
    fn input(text: &str, attachments: &[Attachment]) -> UserInput {
        UserInput {
            text: text.to_string(),
            attachments: attachments.to_vec(),
        }
    }
}

impl AgentProcess for GirardProcess {
    fn send_user_message(&self, text: &str, attachments: &[Attachment]) {
        let input = Self::input(text, attachments);
        let mut gate = self.shared.gate();
        let running = gate.running;
        if running && !text.trim_start().starts_with('/') {
            gate.steered.push_back(input);
            return;
        }
        gate.running = true;
        drop(gate);
        // A slash command sent while a turn runs waits for it, leaving Stop
        // to that turn.
        self.shared
            .dispatch(!running, |token| Command::Send(input, token));
    }

    fn steer(&self, text: &str, attachments: &[Attachment]) -> bool {
        // Slash commands act on the conversation, not in a turn.
        if text.trim_start().starts_with('/') {
            return false;
        }
        let input = Self::input(text, attachments);
        let mut gate = self.shared.gate();
        if gate.running {
            gate.steered.push_back(input);
        } else {
            gate.running = true;
            drop(gate);
            self.shared
                .dispatch(true, |token| Command::Send(input, token));
        }
        true
    }

    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        if let Some(tx) = lock(&self.shared.permissions).remove(request_id) {
            let _ = tx.send(decision);
        }
    }

    fn respond_elicitation(
        &self,
        request_id: &str,
        action: ElicitationAction,
        content: Option<Value>,
    ) {
        if let Some(tx) = lock(&self.shared.elicitations).remove(request_id) {
            let _ = tx.send((action, content));
        }
    }

    fn interrupt(&self) {
        self.shared.cancel_turn();
    }

    fn stop_background_tasks(&self, ids: &[String]) {
        self.shared.stop_background(ids);
    }

    fn set_mode(&self, mode: &str) {
        let mode = crate::normalize_mode(mode);
        self.shared.set_live(|l| l.mode = mode.clone());
        self.shared.emit(Event::ModeChanged { mode });
    }

    fn set_model(&self, model: &str) -> bool {
        self.shared.set_live(|l| l.model = model.to_string());
        true
    }

    fn request_context_usage(&self) -> bool {
        let usage = lock(&self.shared.context).clone();
        match usage {
            Some(usage) => self.shared.emit(Event::ContextUsage(usage)),
            None => self
                .shared
                .emit(Event::ContextUsage(ContextUsage::default())),
        }
        true
    }

    fn set_effort(&self, effort: Option<&str>, default: Option<&str>) -> bool {
        let effort = effort.or(default).map(str::to_string);
        self.shared.set_live(|l| l.effort = effort);
        true
    }

    fn kill(&self) {
        if self.shared.ended.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shared.cancel_turn();
        let running: Vec<String> = lock(&self.shared.background)
            .iter()
            .map(|(t, _)| t.id.clone())
            .collect();
        self.shared.stop_background(&running);
        let _ = self.shared.commands.send(Command::Kill);
    }

    fn ended(&self) -> bool {
        self.shared.actor_done.load(Ordering::SeqCst)
    }
}

impl Drop for GirardProcess {
    fn drop(&mut self) {
        self.kill();
    }
}
