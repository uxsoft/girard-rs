//! A headless workspace around one live harness session: a throwaway data
//! folder, a one-commit Git project, and its Orchestrator on the harness's
//! native provider.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use crate::test_support::{HeadlessExt as _, drawing_cx};
use agent_core::HarnessKind;
use gpui_kit::*;
use serde_json::Value;

use super::Outcome;
use crate::{
    harnesses,
    provider_hub::ProviderStatus,
    session::{PermissionChoice, Session},
    store::{self, AgentSetup, ChatItem, Decision, ProjectRecord, SessionRecord, TestDataDir},
    workspace::Workspace,
};

/// The harness's name in the suite's environment variables.
pub(super) fn var_name(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "CLAUDE",
        HarnessKind::Codex => "CODEX",
        HarnessKind::CopilotCli => "COPILOT",
        HarnessKind::Girard => "GIRARD",
    }
}

/// The provider the harness runs on: `GIRARD_LIVE_<HARNESS>_PROVIDER`, or
/// the one it reaches with its own sign-in. Another provider goes through
/// Girard's gateway, e.g. Codex on `copilot` for Copilot's Claude models.
pub(super) fn provider(harness: HarnessKind) -> String {
    std::env::var(format!("GIRARD_LIVE_{}_PROVIDER", var_name(harness))).unwrap_or_else(|_| {
        // Girard's harness has no sign-in of its own: Copilot by default.
        crate::harnesses::own_provider(harness)
            .unwrap_or(providers::COPILOT_ID)
            .into()
    })
}

/// A provider the harness reaches through Girard's gateway:
/// `GIRARD_LIVE_<HARNESS>_GATEWAY_PROVIDER`, or `copilot` for the harnesses
/// that go through the gateway for it. Copilot CLI's only gateway route is
/// Bedrock, which has no default id.
pub(super) fn gateway_provider(harness: HarnessKind) -> Option<String> {
    std::env::var(format!(
        "GIRARD_LIVE_{}_GATEWAY_PROVIDER",
        var_name(harness)
    ))
    .ok()
    .or_else(|| match harness {
        HarnessKind::ClaudeCode | HarnessKind::Codex | HarnessKind::Girard => {
            Some(providers::COPILOT_ID.into())
        }
        HarnessKind::CopilotCli => None,
    })
}

/// Whether a process started by this one carries `text` in its command
/// line or environment.
pub(super) fn child_process_carries(text: &str) -> bool {
    let processes: Vec<(u32, u32, PathBuf)> = std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            let parent = stat
                .rsplit(')')
                .next()?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()?;
            Some((pid, parent, e.path()))
        })
        .collect();
    let mut ours = vec![std::process::id()];
    let mut grew = true;
    while grew {
        grew = false;
        for (pid, parent, _) in &processes {
            if ours.contains(parent) && !ours.contains(pid) {
                ours.push(*pid);
                grew = true;
            }
        }
    }
    processes
        .iter()
        .filter(|(pid, ..)| *pid != std::process::id() && ours.contains(pid))
        .any(|(.., path)| {
            ["cmdline", "environ"].iter().any(|file| {
                std::fs::read(path.join(file))
                    .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(text))
            })
        })
}

/// The harness's mode that asks before writing files or running commands.
pub(super) fn asking_mode(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "manual",
        HarnessKind::Codex => "read-only",
        HarnessKind::CopilotCli => "agent",
        HarnessKind::Girard => girard_harness::MANUAL,
    }
}

/// The harness's mode that works in the project without asking.
pub(super) fn free_mode(harness: HarnessKind) -> &'static str {
    match harness {
        HarnessKind::ClaudeCode => "acceptEdits",
        HarnessKind::Codex => "full-access",
        HarnessKind::CopilotCli => "autopilot",
        HarnessKind::Girard => girard_harness::FULL_ACCESS,
    }
}

/// Where outcomes and failure dumps go.
pub(super) fn out_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/harness-live")
}

/// What a scenario may set up before the workspace opens.
pub(super) struct Seed<'a> {
    pub data: &'a Path,
    pub record: &'a mut SessionRecord,
    pub project: &'a mut ProjectRecord,
    /// More sessions of the project, saved alongside the Orchestrator.
    pub extra: &'a mut Vec<SessionRecord>,
    /// Start the embedded browser, for the browser tools.
    pub browser: bool,
}

pub(super) struct LiveRig {
    pub harness: HarnessKind,
    pub provider: String,
    pub model: String,
    pub repo: PathBuf,
    pub data: PathBuf,
    pub project_id: String,
    pub cx: HeadlessAppContext,
    handle: AnyWindowHandle,
    pub workspace: Entity<Workspace>,
    pub session: Entity<Session>,
    /// Allow every permission request as it comes, for scenarios that
    /// aren't about permissions.
    pub auto_allow: bool,
    last_pump: Instant,
    // Dropped last: the workspace's files live here.
    _data: TestDataDir,
    _temp: tempfile::TempDir,
}

/// Runs `body` in a fresh rig for `harness`, failing with its error after
/// dumping the conversation for a look.
pub(super) fn live(
    id: &str,
    harness: HarnessKind,
    seed: impl FnOnce(&mut Seed),
    body: impl FnOnce(&mut LiveRig) -> Result<Outcome, String>,
) -> Outcome {
    let mut rig = match LiveRig::start(harness, seed) {
        Ok(rig) => rig,
        Err(outcome) => return outcome,
    };
    let outcome = body(&mut rig).unwrap_or_else(Outcome::Fail);
    if !matches!(outcome, Outcome::Pass) {
        rig.dump(id);
    }
    rig.finish();
    outcome
}

/// Fails the scenario with the message unless `cond` holds.
macro_rules! ensure {
    ($cond:expr, $($why:tt)+) => {
        if !$cond {
            return Err(format!($($why)+));
        }
    };
}
pub(super) use ensure;

impl LiveRig {
    pub fn start(harness: HarnessKind, seed: impl FnOnce(&mut Seed)) -> Result<Self, Outcome> {
        if harnesses::binary(harness).is_none() {
            return Err(Outcome::Skipped(format!(
                "{} isn't installed",
                harness.label()
            )));
        }
        let temp = tempfile::tempdir().unwrap();
        let data_dir = if std::env::var_os("GIRARD_LIVE_SANDBOX").is_some() {
            if std::env::var_os(store::DATA_DIR_VAR).is_some() {
                return Err(Outcome::Skipped("unset GIRARD_DATA_DIR".into()));
            }
            // Containers start on other threads, which have the process's
            // throwaway folder.
            std::thread::spawn(store::data_dir).join().unwrap()
        } else {
            temp.path().join("data")
        };
        let data = TestDataDir::new(data_dir.clone());
        let repo = temp.path().join("repo");
        init_repo(&repo);
        let mut project = ProjectRecord::new("Live".into(), repo.clone());
        let mut record = SessionRecord::new(
            &project,
            AgentSetup {
                harness,
                provider: provider(harness),
                mode: harnesses::get(harness).default_mode(),
                ..Default::default()
            },
        );
        record.role = crate::store::SessionRole::Orchestrator;
        record.title = "Orchestrator".into();
        let mut extra = Vec::new();
        let mut seeded = Seed {
            data: &data_dir,
            record: &mut record,
            project: &mut project,
            extra: &mut extra,
            browser: false,
        };
        seed(&mut seeded);
        let browser = seeded.browser;
        // A scenario may put the session on another provider.
        let provider = record.setup.provider.clone();
        let girard = crate::canvas::browser::test_subprocess_binary();
        if browser && girard.is_none() {
            return Err(Outcome::Skipped(
                "the browser needs a built girard binary (cargo build -p girard)".into(),
            ));
        }
        // CEF starts once per process; a later rig's browser never would.
        static BROWSER_STARTED: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if browser && BROWSER_STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
            return Err(Outcome::Skipped(
                "the embedded browser starts once per test process; run the browser scenario \
                 on its own (GIRARD_LIVE_ONLY=browser) for each harness"
                    .into(),
            ));
        }
        project.orchestrator_session_id = Some(record.id.clone());
        store::save_projects(std::slice::from_ref(&project)).unwrap();
        store::save_session(&record).unwrap();
        for r in &extra {
            store::save_session(r).unwrap();
        }

        let mut cx = drawing_cx();
        cx.update(|cx| {
            // As the app starts up (main.rs).
            crate::girard_tools::init(cx);
            crate::search_tool::init(cx);
            crate::skills::init(cx);
            crate::sandboxes::init(cx);
            crate::agents::init(cx);
            crate::code_review::init(cx);
            crate::pinned_models::init(cx);
            crate::canvas::browser::init(cx);
            if browser && let Some(girard) = girard {
                crate::canvas::browser::init_test_runtime(girard, cx);
            }
        });
        let (handle, workspace) = cx.open_workspace((1240., 820.));
        let handle: AnyWindowHandle = handle.into();
        let session = cx
            .update(|cx| {
                workspace
                    .read(cx)
                    .sessions
                    .iter()
                    .find(|s| s.read(cx).id() == record.id)
                    .cloned()
            })
            .expect("the seeded session is restored");
        let mut rig = Self {
            harness,
            provider,
            model: String::new(),
            repo,
            data: data_dir,
            project_id: project.id.clone(),
            cx,
            handle,
            workspace,
            session,
            auto_allow: false,
            last_pump: Instant::now(),
            _data: data,
            _temp: temp,
        };
        let active = rig.session.clone();
        rig.ws(|w, _, _| {
            w.active = Some(active);
            w.settings.ui.active_board = None;
        });
        rig.connect()?;
        Ok(rig)
    }

    /// Waits for the harness's native provider and picks the model.
    fn connect(&mut self) -> Result<(), Outcome> {
        let provider = self.provider.clone();
        let provider = provider.as_str();
        let deadline = Instant::now() + Duration::from_secs(90);
        let conn = loop {
            self.pump();
            let status = self
                .cx
                .update(|cx| self.workspace.read(cx).hub.read(cx).status(provider));
            match status {
                ProviderStatus::Connected(conn) => break conn,
                ProviderStatus::SignedOut => {
                    return Err(Outcome::Skipped(format!("not signed in to {provider}")));
                }
                ProviderStatus::Error(e) => {
                    return Err(Outcome::Skipped(format!("{provider} unavailable: {e}")));
                }
                ProviderStatus::Unavailable(u) => {
                    return Err(Outcome::Skipped(format!("{provider} unavailable: {u}")));
                }
                _ if Instant::now() > deadline => {
                    return Err(Outcome::Skipped(format!("{provider} didn't connect")));
                }
                _ => {}
            }
        };
        let var = format!("GIRARD_LIVE_{}_MODEL", var_name(self.harness));
        let model = match std::env::var(&var) {
            Ok(m) => Some(m),
            Err(_) if self.harness == HarnessKind::ClaudeCode => conn
                .models
                .iter()
                .filter(|m| m.id.contains("haiku"))
                .max_by(|a, b| agent_core::models::cmp_newest(&a.id, &b.id))
                .map(|m| m.id.clone()),
            Err(_) => self.cx.update(|cx| {
                let w = self.workspace.read(cx);
                w.hub
                    .read(cx)
                    .default_choice(self.harness, Some(provider), None)
                    .map(|c| c.model.id)
            }),
        };
        let Some(model) = model else {
            return Err(Outcome::Skipped(format!("{provider} offers no model")));
        };
        self.model = model.clone();
        super::report::MODEL.with_borrow_mut(|m| *m = format!("{model} via {provider}"));
        // Every session of the project runs on it.
        let provider = provider.to_string();
        let sessions = self
            .cx
            .update(|cx| self.workspace.read(cx).sessions.clone());
        for session in sessions {
            let (provider, model) = (provider.clone(), model.clone());
            self.cx
                .update(|cx| session.update(cx, |s, cx| s.set_model(provider, model, cx)));
        }
        self.pump();
        Ok(())
    }

    /// Lets the app run: tasks woken by the harness, and timers as far as
    /// real time went.
    pub fn pump(&mut self) {
        let now = Instant::now();
        self.cx.advance_clock(now - self.last_pump);
        self.last_pump = now;
        self.cx.run_until_parked();
        if self.auto_allow {
            // Every session of the workspace: tickets and reviewers too.
            let workspace = self.workspace.clone();
            self.cx.update(|cx| {
                for session in workspace.read(cx).sessions.clone() {
                    session.update(cx, |s, cx| {
                        let pending: Vec<usize> = s
                            .record
                            .items
                            .iter()
                            .enumerate()
                            .filter(|(_, i)| {
                                matches!(i, ChatItem::Permission { decision, .. } if *decision == Decision::Pending)
                            })
                            .map(|(ix, _)| ix)
                            .collect();
                        for ix in pending {
                            s.respond_permission(ix, PermissionChoice::Allow, cx);
                        }
                    })
                }
            });
            self.cx.run_until_parked();
        }
        std::thread::sleep(Duration::from_millis(40));
    }

    /// Pumps until `done` holds, or `timeout` passes.
    pub fn wait_until(
        &mut self,
        timeout: Duration,
        mut done: impl FnMut(&mut Self) -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.pump();
            if done(self) {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
        }
    }

    /// Whether a turn runs, or is about to: after a restart the message waits
    /// for the old process to end, and a new sandbox for its container.
    pub fn busy(&mut self) -> bool {
        let session = self.session.clone();
        self.cx.update(|cx| {
            let session = session.read(cx);
            let preparing = matches!(
                session.record.items.iter().next_back(),
                Some(ChatItem::ContainerPrep { error: None, .. })
            );
            session.is_busy() || session.holds_message() || preparing
        })
    }

    /// Whether the session shows working: in a turn, or running background
    /// tasks.
    pub fn working(&mut self) -> bool {
        let session = self.session.clone();
        self.cx.update(|cx| session.read(cx).is_working())
    }

    /// Waits for the running turn to end.
    pub fn wait_idle(&mut self, timeout: Duration) -> Result<(), String> {
        // A turn starts on the next pump at the latest.
        self.pump();
        ensure!(
            self.wait_until(timeout, |r| !r.busy()),
            "the turn didn't end within {}s",
            timeout.as_secs()
        );
        Ok(())
    }

    /// Runs `f` on the workspace in its window.
    pub fn ws<R>(
        &mut self,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let r = self
            .cx
            .update_window(self.handle, |_, window, cx| {
                workspace.update(cx, |w, cx| f(w, window, cx))
            })
            .unwrap();
        self.pump();
        r
    }

    pub fn with_session<R>(
        &mut self,
        f: impl FnOnce(&mut Session, &mut Context<Session>) -> R,
    ) -> R {
        let session = self.session.clone();
        let r = self.cx.update(|cx| session.update(cx, f));
        self.pump();
        r
    }

    pub fn read_session<R>(&mut self, f: impl FnOnce(&Session) -> R) -> R {
        let session = self.session.clone();
        self.cx.update(|cx| f(session.read(cx)))
    }

    /// Sends `text` as the app does for the user's messages.
    pub fn send(&mut self, text: &str) -> Result<(), String> {
        let session = self.session.clone();
        let text = text.to_string();
        self.ws(|w, _, cx| w.send_on_behalf(text, &session, cx))
    }

    /// Sends `text` and waits for the turn to end.
    pub fn turn(&mut self, text: &str) -> Result<(), String> {
        self.send(text)?;
        self.wait_idle(Duration::from_secs(240))
    }

    pub fn items(&mut self) -> Vec<ChatItem> {
        self.read_session(|s| s.record.items.iter().cloned().collect())
    }

    /// The conversation's tool calls: name, input, result, error, nested.
    pub fn tools(&mut self) -> Vec<(String, Value, Option<String>, bool, bool)> {
        self.items()
            .into_iter()
            .filter_map(|i| match i {
                ChatItem::Tool {
                    name,
                    input,
                    result,
                    is_error,
                    nested,
                    ..
                } => Some((name, input, result, is_error, nested)),
                _ => None,
            })
            .collect()
    }

    /// Whether a tool whose name ends with `suffix` ran without error.
    pub fn tool_ok(&mut self, suffix: &str) -> bool {
        self.tools()
            .iter()
            .any(|(name, _, _, err, _)| name.ends_with(suffix) && !err)
    }

    /// Everything the agent wrote.
    pub fn assistant_text(&mut self) -> String {
        self.items()
            .into_iter()
            .filter_map(|i| match i {
                ChatItem::Assistant { text, .. } => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The text of the agent's last message.
    pub fn last_reply(&mut self) -> String {
        self.items()
            .into_iter()
            .rev()
            .find_map(|i| match i {
                ChatItem::Assistant { text, .. } => Some(text),
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Index of the last item `pick` accepts.
    pub fn last_index(&mut self, pick: impl Fn(&ChatItem) -> bool) -> Option<usize> {
        self.items().iter().rposition(pick)
    }

    /// Waits for an item `pick` accepts, or for the turn to end without one.
    pub fn wait_for_item(
        &mut self,
        timeout: Duration,
        pick: impl Fn(&ChatItem) -> bool,
    ) -> Option<usize> {
        let mut found = None;
        self.pump();
        self.wait_until(timeout, |r| {
            found = r.last_index(&pick);
            found.is_some() || !r.busy()
        });
        found
    }

    pub fn error(&mut self) -> Option<String> {
        self.read_session(|s| s.error().map(str::to_string))
    }

    /// Writes the conversation and the session's error next to the outcomes.
    pub fn dump(&mut self, id: &str) {
        let dir = out_dir().join("dumps");
        std::fs::create_dir_all(&dir).ok();
        let items = self.items();
        let error = self.error();
        let dump = serde_json::json!({
            "harness": self.harness,
            "model": self.model,
            "error": error,
            "items": items,
        });
        let path = dir.join(format!("{id}-{:?}.json", self.harness));
        std::fs::write(path, serde_json::to_string_pretty(&dump).unwrap()).ok();
    }

    /// Stops the harness and lets the workspace settle.
    pub fn finish(&mut self) {
        self.with_session(|s, cx| s.stop(cx));
        self.wait_until(Duration::from_secs(5), |r| {
            let session = r.session.clone();
            r.cx.update(|cx| !session.read(cx).has_process())
        });
    }
}

/// A Git repository with one commit on `main`.
pub(super) fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(path.join("README.md"), "# Live\n").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "live@example.com"],
        &["config", "user.name", "Live"],
        &["add", "."],
        &["commit", "-q", "-m", "Start"],
    ] {
        let ok = Command::new("git")
            .args(args)
            .current_dir(path)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }
}
