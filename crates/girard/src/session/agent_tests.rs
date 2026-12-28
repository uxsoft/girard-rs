use crate::session::{ContextState, Session, SessionEvent, SpawnContext};
use crate::store::{self, AgentSetup, ChatItem, ProjectRecord, SessionRecord, TestDataDir};
use agent_core::{
    AgentProcess, Binding, Event, EventStream, Harness, HarnessKind, ModeInfo, PermissionDecision,
    ResultInfo, SpawnRequest, Usage,
};
use gpui_kit::{AppContext as _, TestAppContext};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

mod permissions;
mod plans;
mod recovery;
mod turns;

#[derive(Default)]
struct Observed {
    requests: Vec<SpawnRequest>,
    messages: Vec<String>,
    /// What each sent message carried.
    attachments: Vec<Vec<agent_core::Attachment>>,
    kills: usize,
    accepts_steering: bool,
    /// Mode switches and permission answers, in the order they were sent.
    controls: Vec<String>,
    /// The input each allowed permission request went ahead with.
    allowed_inputs: Vec<serde_json::Value>,
    /// The message each denial carried, and whether it stopped the turn.
    denials: Vec<(String, bool)>,
    /// The content each answered elicitation carried.
    elicitation_content: Vec<Option<serde_json::Value>>,
    /// The background tasks Stop ended.
    stopped_tasks: Vec<String>,
    interrupts: usize,
    /// Processes ended mid-turn.
    terminations: usize,
    /// Ended processes are still running.
    still_ending: bool,
}

struct FakeHarness(HarnessKind, Arc<Mutex<Observed>>);

struct FakeProcess(
    Arc<Mutex<Observed>>,
    futures::channel::mpsc::UnboundedSender<Event>,
);

impl Session {
    /// As though its harness ran, in a container or not.
    pub(crate) fn pretend_to_run(&mut self, in_container: bool) {
        let (events, _) = futures::channel::mpsc::unbounded();
        self.process = Some(Box::new(FakeProcess(Default::default(), events)));
        self.process_in_container = in_container;
    }
}

impl AgentProcess for FakeProcess {
    fn send_user_message(&self, text: &str, attachments: &[agent_core::Attachment]) {
        let mut observed = self.0.lock().unwrap();
        observed.messages.push(text.into());
        observed.attachments.push(attachments.to_vec());
    }
    fn steer(&self, text: &str, _attachments: &[agent_core::Attachment]) -> bool {
        let mut observed = self.0.lock().unwrap();
        if !observed.accepts_steering {
            return false;
        }
        observed.messages.push(text.into());
        true
    }
    fn respond_permission(&self, request_id: &str, decision: PermissionDecision) {
        let mut observed = self.0.lock().unwrap();
        let kind = match decision {
            PermissionDecision::Deny { message, interrupt } => {
                observed.denials.push((message, interrupt));
                "deny"
            }
            PermissionDecision::Allow { updated_input } => {
                observed.allowed_inputs.push(updated_input);
                "allow"
            }
            PermissionDecision::AllowAlways { updated_input, .. } => {
                observed.allowed_inputs.push(updated_input);
                "allow-always"
            }
        };
        observed.controls.push(format!("{kind}:{request_id}"));
    }
    fn respond_elicitation(
        &self,
        request_id: &str,
        action: agent_core::ElicitationAction,
        content: Option<serde_json::Value>,
    ) {
        let mut observed = self.0.lock().unwrap();
        observed
            .controls
            .push(format!("elicit-{}:{request_id}", action.as_str()));
        observed.elicitation_content.push(content);
    }
    fn interrupt(&self) {
        self.0.lock().unwrap().interrupts += 1;
    }
    fn stop_background_tasks(&self, ids: &[String]) {
        self.0.lock().unwrap().stopped_tasks.extend_from_slice(ids);
    }
    fn set_mode(&self, mode: &str) {
        self.0.lock().unwrap().controls.push(format!("mode:{mode}"));
    }
    fn set_model(&self, _: &str) -> bool {
        true
    }
    fn kill(&self) {
        self.0.lock().unwrap().kills += 1;
        self.1.close_channel();
    }
    fn terminate(&self) {
        self.0.lock().unwrap().terminations += 1;
        self.1.close_channel();
    }
    fn ended(&self) -> bool {
        !self.0.lock().unwrap().still_ending
    }
}

impl Harness for FakeHarness {
    fn kind(&self) -> HarnessKind {
        self.0
    }
    fn binary(&self) -> Option<PathBuf> {
        None
    }
    fn modes(&self) -> Vec<ModeInfo> {
        vec![ModeInfo::new("test", "Test", "")]
    }
    fn spawn(&self, request: SpawnRequest) -> anyhow::Result<(Box<dyn AgentProcess>, EventStream)> {
        self.1.lock().unwrap().requests.push(request);
        let (tx, rx) = futures::channel::mpsc::unbounded();
        Ok((Box::new(FakeProcess(self.1.clone(), tx)), rx))
    }
}

fn result(error: bool) -> Event {
    Event::Result(ResultInfo {
        subtype: if error { "error" } else { "success" }.into(),
        is_error: error,
        result: None,
        duration_ms: 1,
        num_turns: 1,
        usage: Usage::default(),
    })
}

fn failed_with(text: &str) -> Event {
    Event::Result(ResultInfo {
        subtype: "success".into(),
        is_error: true,
        result: Some(text.into()),
        duration_ms: 1,
        num_turns: 1,
        usage: Usage::default(),
    })
}

fn offering(names: &[&str]) -> Event {
    Event::Commands(
        names
            .iter()
            .map(|name| agent_core::SlashCommand {
                name: name.to_string(),
                description: String::new(),
                argument_hint: String::new(),
            })
            .collect(),
    )
}

fn queued(s: &Session) -> Vec<&str> {
    s.queue.iter().map(|m| m.text.as_str()).collect()
}

/// The last notice's text and buttons.
fn last_notice(s: &Session) -> Option<(&str, Option<crate::store::NoticeAction>)> {
    s.record.items.iter().rev().find_map(|i| match i {
        ChatItem::Notice { text, action, .. } => Some((text.as_str(), action.clone())),
        _ => None,
    })
}

fn init(session_id: &str) -> Event {
    Event::Init {
        session_id: session_id.into(),
        model: String::new(),
        cwd: String::new(),
        permission_mode: "test".into(),
        tools: vec![],
        mcp_problems: vec![],
    }
}

fn fake_spawn(kind: HarnessKind, observed: &Arc<Mutex<Observed>>) -> SpawnContext {
    SpawnContext {
        effort: None,
        harness: Arc::new(FakeHarness(kind, observed.clone())),
        binding: Binding::Native,
        env: vec![],
        mcp_servers: vec![],
        mcp_skipped: vec![],
        container: None,
        agent_context: None,
        read_dirs: Vec::new(),
        unsupported_modes: Vec::new(),
        auto_review: None,
        models: Vec::new(),
    }
}

fn recovery_session(
    kind: HarnessKind,
    temp: &tempfile::TempDir,
    cx: &mut TestAppContext,
) -> (
    gpui_kit::Entity<Session>,
    SpawnContext,
    Arc<Mutex<Observed>>,
) {
    let observed = Arc::new(Mutex::new(Observed::default()));
    let spawn = fake_spawn(kind, &observed);
    let project = ProjectRecord::new("Project".into(), temp.path().into());
    let record = SessionRecord::new(&project, setup_for(kind));
    (cx.new(|cx| Session::new(record, cx)), spawn, observed)
}

/// A temporary folder holding Girard's data for one test.
fn data_dir() -> (tempfile::TempDir, TestDataDir) {
    let temp = tempfile::tempdir().unwrap();
    let data = TestDataDir::new(temp.path().join("data"));
    (temp, data)
}

fn setup_for(harness: HarnessKind) -> AgentSetup {
    AgentSetup {
        harness,
        ..Default::default()
    }
}
