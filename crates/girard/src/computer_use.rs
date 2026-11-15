//! Computer use: agents see the screen and drive the mouse and keyboard,
//! once the user has approved the apps for the task (see
//! docs/computer-use.md).
//!
//! The app-wide [`ComputerUse`] hub holds the one session that may control
//! the computer at a time, and the worker thread that owns the desktop. It
//! ends the session when the agent stops, its turn ends, it idles, or the
//! user stops it; the workspace shows all of that.

pub mod actions;
pub mod card;
pub mod desktop;
pub mod indicator;
pub mod keys;
pub mod policy;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use futures::{FutureExt as _, channel::oneshot, future::BoxFuture};
use gpui_kit::*;

use actions::{Grant, WorkerState};
use desktop::{Desktop, Display, Kind};

/// How long a session may go without an action before it ends.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How often the idle timeout is checked.
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// Why a session ended, as the chat and notifications say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    UserStopped,
    AgentStopped,
    TurnEnded,
    Idle,
    GirardInput,
    SessionClosed,
}

impl EndReason {
    /// "Computer use ended: …" and the agent's error, in a few words.
    pub fn label(self) -> &'static str {
        match self {
            EndReason::UserStopped => "you stopped it",
            EndReason::AgentStopped => "the agent is done",
            EndReason::TurnEnded => "the turn ended",
            EndReason::Idle => "idle for 5 minutes",
            EndReason::GirardInput => "you used Girard",
            EndReason::SessionClosed => "the session closed",
        }
    }

    /// What the agent hears when it acts after the session ended.
    fn for_agent(self) -> &'static str {
        match self {
            EndReason::UserStopped | EndReason::GirardInput => "the user stopped it",
            EndReason::AgentStopped => "you stopped it",
            EndReason::TurnEnded => "your turn ended",
            EndReason::Idle => "it was idle for 5 minutes",
            EndReason::SessionClosed => "the session closed",
        }
    }
}

/// A running session.
pub struct Active {
    pub session_id: String,
    pub session_title: String,
    pub grant: Grant,
    pub displays: Vec<Display>,
    /// When it started, as the strip shows it.
    pub started_at: chrono::DateTime<chrono::Local>,
    last_action: Instant,
    worker: Worker,
}

impl Active {
    /// What the strip and pill say the agent may use.
    pub fn scope_label(&self) -> String {
        if self.grant.enforce {
            self.grant.names.join(", ")
        } else {
            "whole desktop".into()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ComputerUseEvent {
    Started {
        session_id: String,
    },
    Ended {
        session_id: String,
        title: String,
        reason: EndReason,
    },
}

pub struct ComputerUse {
    kind: Kind,
    /// The session whose desktop is opening, which holds the lock already.
    starting: Option<String>,
    active: Option<Active>,
    /// Why each session's latest computer use ended, for its next action.
    ended: std::collections::HashMap<String, EndReason>,
    idle: Option<Task<()>>,
    /// Opens the desktop on the worker thread; a fake one in tests.
    opener: fn(Kind) -> Result<Box<dyn Desktop>, String>,
}

impl EventEmitter<ComputerUseEvent> for ComputerUse {}

#[cfg(not(test))]
const OPENER: fn(Kind) -> Result<Box<dyn Desktop>, String> = desktop::open;
#[cfg(test)]
const OPENER: fn(Kind) -> Result<Box<dyn Desktop>, String> =
    |_| Ok(Box::new(actions::fake::FakeDesktop::default()));

/// The app-wide hub.
pub fn hub(cx: &mut App) -> Entity<ComputerUse> {
    crate::hub::get_or_init(cx, |cx| {
        cx.new(|_| ComputerUse {
            // Tests never touch the real desktop: a fake one that Girard
            // can't see the windows of, as on Wayland.
            kind: if cfg!(test) {
                Kind::Wayland
            } else {
                Kind::current()
            },
            starting: None,
            active: None,
            ended: Default::default(),
            idle: None,
            opener: OPENER,
        })
    })
}

impl ComputerUse {
    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// Pretends to be on another desktop, as tests on a fake one need.
    #[cfg(test)]
    pub fn set_kind(&mut self, kind: Kind) {
        self.kind = kind;
    }

    pub fn active(&self) -> Option<&Active> {
        self.active.as_ref()
    }

    pub fn is_active_for(&self, session_id: &str) -> bool {
        self.active
            .as_ref()
            .is_some_and(|a| a.session_id == session_id)
    }

    /// The session holding the computer other than `session_id`: its title.
    pub fn held_by_other(&self, session_id: &str) -> Option<String> {
        match (&self.active, &self.starting) {
            (Some(active), _) if active.session_id != session_id => {
                Some(active.session_title.clone())
            }
            (None, Some(starting)) if starting != session_id => Some("another session".into()),
            _ => None,
        }
    }

    /// Starts `session_id`'s session with `apps` (as the user approved them),
    /// or adds them to its running one. Answers with the displays once the
    /// desktop is open, which on Wayland waits for the portal's dialog.
    pub fn grant(
        &mut self,
        session_id: String,
        session_title: String,
        apps: Vec<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<Display>, String>> {
        if let Some(title) = self.held_by_other(&session_id) {
            return Task::ready(Err(format!(
                "\"{title}\" is using the computer. Only one session can at a time."
            )));
        }
        if let Some(active) = self.active.as_mut() {
            for app in apps {
                if active.grant.apps.insert(policy::normalize(&app)) {
                    active.grant.names.push(app);
                }
            }
            active.last_action = crate::motion::now(cx);
            cx.notify();
            return Task::ready(Ok(active.displays.clone()));
        }
        if self.starting.is_some() {
            return Task::ready(Err("Computer use is already starting.".into()));
        }
        self.starting = Some(session_id.clone());
        self.ended.remove(&session_id);
        let kind = self.kind;
        let opener = self.opener;
        let opening = Worker::start(move || opener(kind));
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            this.update(cx, |this, cx| {
                if this.starting.as_deref() != Some(session_id.as_str()) {
                    // Stopped while the desktop was opening.
                    return Err("Computer use was stopped before it started.".to_string());
                }
                this.starting = None;
                let (worker, displays) = opened?;
                let grant = Grant {
                    apps: apps.iter().map(|a| policy::normalize(a)).collect(),
                    enforce: kind.enforceable(),
                    own_pid: std::process::id(),
                    names: apps,
                };
                let now = crate::motion::now(cx);
                this.active = Some(Active {
                    session_id: session_id.clone(),
                    session_title,
                    grant,
                    displays: displays.clone(),
                    started_at: chrono::Local::now(),
                    last_action: now,
                    worker,
                });
                this.watch_idle(cx);
                cx.emit(ComputerUseEvent::Started { session_id });
                cx.notify();
                Ok(displays)
            })
            .unwrap_or_else(|_| Err("Girard is closing.".into()))
        })
    }

    fn watch_idle(&mut self, cx: &mut Context<Self>) {
        self.idle = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(IDLE_CHECK).await;
                let idle = this
                    .update(cx, |this, cx| {
                        let now = crate::motion::now(cx);
                        this.active
                            .as_ref()
                            .map(|a| now.duration_since(a.last_action) >= IDLE_TIMEOUT)
                    })
                    .ok()
                    .flatten();
                match idle {
                    Some(true) => {
                        this.update(cx, |this, cx| this.end(EndReason::Idle, cx))
                            .ok();
                        return;
                    }
                    Some(false) => {}
                    None => return,
                }
            }
        }));
    }

    /// Runs action `call` for `session_id` on the worker thread.
    pub fn act(
        &mut self,
        session_id: &str,
        call: crate::local_server::ComputerCall,
        cx: &mut Context<Self>,
    ) -> Result<BoxFuture<'static, Result<serde_json::Value, String>>, String> {
        let Some(active) = self.active.as_mut().filter(|a| a.session_id == session_id) else {
            return Err(self.not_active(session_id));
        };
        active.last_action = crate::motion::now(cx);
        let grant = active.grant.clone();
        Ok(active.worker.run(move |state| state.act(&call, &grant)))
    }

    /// What an action without a session hears.
    fn not_active(&self, session_id: &str) -> String {
        match self.ended.get(session_id) {
            Some(reason) => format!(
                "Computer use ended ({}). Ask again with request_computer_access.",
                reason.for_agent()
            ),
            None => {
                "You don't have computer access. Ask with request_computer_access first.".into()
            }
        }
    }

    /// Ends the running session, if any.
    pub fn end(&mut self, reason: EndReason, cx: &mut Context<Self>) {
        self.starting = None;
        let Some(active) = self.active.take() else {
            return;
        };
        self.idle = None;
        self.ended.insert(active.session_id.clone(), reason);
        cx.emit(ComputerUseEvent::Ended {
            session_id: active.session_id,
            title: active.session_title,
            reason,
        });
        cx.notify();
        // Dropping the worker closes the desktop once its last job is done.
        drop(active.worker);
    }

    /// Ends `session_id`'s session, if it has the running one.
    pub fn end_for(&mut self, session_id: &str, reason: EndReason, cx: &mut Context<Self>) {
        if self.starting.as_deref() == Some(session_id) {
            self.starting = None;
        }
        if self.is_active_for(session_id) {
            self.end(reason, cx);
        }
    }
}

type Job = Box<dyn FnOnce(&mut WorkerState) + Send>;

/// What a job queued or running when the session ended answers.
pub const ENDED: &str = "Computer use has ended.";

/// The thread that owns the desktop for a session: input libraries want
/// one thread, and screenshots stay off the main one.
pub struct Worker {
    tx: mpsc::Sender<Job>,
    /// Set when the session ends: jobs still queued fail instead of
    /// running, and a running one stops between its steps.
    cancelled: Arc<AtomicBool>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

impl Worker {
    /// Starts the thread, which opens the desktop with `open`.
    fn start(
        open: impl FnOnce() -> Result<Box<dyn Desktop>, String> + Send + 'static,
    ) -> impl std::future::Future<Output = Result<(Worker, Vec<Display>), String>> {
        let (opened_tx, opened) = oneshot::channel();
        let (tx, rx) = mpsc::channel::<Job>();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let spawned = std::thread::Builder::new()
            .name("girard-computer-use".into())
            .spawn(move || {
                let state = open().and_then(|desktop| WorkerState::new(desktop, worker_cancelled));
                let mut state = match state {
                    Ok(state) => {
                        opened_tx.send(Ok(state.displays.clone())).ok();
                        state
                    }
                    Err(e) => {
                        opened_tx.send(Err(e)).ok();
                        return;
                    }
                };
                while let Ok(job) = rx.recv() {
                    job(&mut state);
                }
            });
        async move {
            spawned.map_err(|e| format!("Girard couldn't start computer use: {e}"))?;
            let displays = opened
                .await
                .map_err(|_| "Computer use stopped while starting.".to_string())??;
            Ok((Worker { tx, cancelled }, displays))
        }
    }

    fn run<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut WorkerState) -> Result<T, String> + Send + 'static,
    ) -> BoxFuture<'static, Result<T, String>> {
        let (reply, answer) = oneshot::channel();
        let sent = self.tx.send(Box::new(move |state| {
            let result = if state.cancelled() {
                Err(ENDED.to_string())
            } else {
                job(state)
            };
            reply.send(result).ok();
        }));
        async move {
            sent.map_err(|_| ENDED.to_string())?;
            answer.await.map_err(|_| ENDED.to_string())?
        }
        .boxed()
    }
}

/// The apps on screen for `list_apps`, read off the main thread.
pub fn list_apps(kind: Kind) -> Result<serde_json::Value, String> {
    let Some(windows) = desktop::window_list(kind)? else {
        return Ok(serde_json::json!({
            "enforceable": false,
            "note": "This desktop (Wayland) doesn't let Girard see other apps' windows. Name the \
        apps you need anyway; the user's approval will cover the whole desktop.",
        }));
    };
    let own = std::process::id();
    let mut apps: Vec<(String, bool)> = Vec::new();
    for window in windows {
        if window.pid == own
            || window.shell
            || policy::is_shell_app(&window.app)
            || policy::is_girard(&window.app)
            || window.app.trim().is_empty()
        {
            continue;
        }
        match apps.iter_mut().find(|(a, _)| a == &window.app) {
            Some((_, focused)) => *focused |= window.focused,
            None => apps.push((window.app, window.focused)),
        }
    }
    Ok(serde_json::json!({
        "enforceable": true,
        "apps": apps
            .into_iter()
            .map(|(name, focused)| serde_json::json!({ "name": name, "focused": focused }))
            .collect::<Vec<_>>(),
    }))
}

#[cfg(test)]
mod tests;
