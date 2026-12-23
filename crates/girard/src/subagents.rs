//! What the session's subagents are doing, kept live while Girard runs: the
//! chips above the composer and the canvas's Subagents tab read it. It is
//! not saved; the transcript keeps the subagents' tool calls as before.
//!
//! A subagent is known by the id of the tool call that launched it (Claude
//! Code's `Task` / `Agent`, Codex's spawned agents shown as `Agent`, Girard's
//! own `Task`). Its events carry that id as their `parent_tool_use_id`.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use agent_core::{BackgroundTask, ContentBlock};
use serde_json::Value;

/// How many ended background tasks are kept, for a launch result that
/// comes after its task's end.
const ENDED_KEPT: usize = 16;

/// The most of one tool output kept, so a long run stays small.
const OUTPUT_KEPT: usize = 16_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubagentStatus {
    Running,
    Done,
    Failed,
    Stopped,
}

impl SubagentStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Done => "Done",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Thinking(String),
    Text(String),
    Tool(ToolStep),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolStep {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub result: Option<String>,
    pub is_error: bool,
    pub started: Instant,
    pub ended: Option<Instant>,
}

impl ToolStep {
    /// How long it ran, or has run by `now`.
    pub fn elapsed(&self, now: Instant) -> Duration {
        self.ended
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }
}

/// What a subagent is streaming: its thinking or its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Text,
    Thinking,
}

#[derive(Clone, Debug)]
pub struct Subagent {
    /// The id of the tool call that launched it.
    pub launch_id: String,
    /// The subagent that launched this one, for nested subagents.
    pub parent: Option<String>,
    /// Its kind of agent (`subagent_type`), e.g. `Explore`; may be empty.
    pub kind: String,
    pub description: String,
    pub prompt: String,
    pub model: Option<String>,
    /// It runs in the background, past its launcher's result: the result
    /// said it was launched.
    pub background: bool,
    /// The harness's background task for it, which Stop stops.
    pub task_id: Option<String>,
    /// The agent id its launch result named (Claude Code's background
    /// agents), which names its task.
    agent_id: Option<String>,
    /// The session's turn it was launched in.
    pub turn: u64,
    pub started: Instant,
    pub ended: Option<Instant>,
    pub status: SubagentStatus,
    pub steps: Vec<Step>,
    /// What it is streaming now.
    pub streaming: Option<(StreamKind, String)>,
    /// Output tokens, as the provider counted them; 0 when not reported.
    pub tokens: u64,
    /// What it returned to the agent that launched it.
    pub result: Option<String>,
}

impl Subagent {
    /// Its name in the UI: its kind, or what it was asked when it's the
    /// general-purpose one.
    pub fn label(&self) -> String {
        let kind = self.kind.trim();
        if kind.is_empty() || kind == "general-purpose" {
            let description = self.description.trim();
            if description.is_empty() {
                "Subagent".into()
            } else {
                description.to_string()
            }
        } else {
            kind.to_string()
        }
    }

    pub fn is_running(&self) -> bool {
        self.status == SubagentStatus::Running
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        self.ended
            .unwrap_or(now)
            .saturating_duration_since(self.started)
    }

    pub fn tools(&self) -> impl DoubleEndedIterator<Item = &ToolStep> {
        self.steps.iter().filter_map(|s| match s {
            Step::Tool(t) => Some(t),
            _ => None,
        })
    }

    pub fn tool_count(&self) -> usize {
        self.tools().count()
    }

    /// The last `n` tool calls, oldest first.
    pub fn last_tools(&self, n: usize) -> Vec<&ToolStep> {
        let mut last: Vec<_> = self.tools().rev().take(n).collect();
        last.reverse();
        last
    }

    /// The files it wrote or edited, each once.
    pub fn files_edited(&self) -> usize {
        let mut paths: Vec<&str> = self
            .tools()
            .filter(|t| {
                matches!(
                    t.name.as_str(),
                    "Edit" | "Write" | "MultiEdit" | "NotebookEdit"
                )
            })
            .filter_map(|t| {
                t.input["file_path"]
                    .as_str()
                    .or_else(|| t.input["notebook_path"].as_str())
            })
            .collect();
        paths.sort_unstable();
        paths.dedup();
        paths.len()
    }

    /// Stop can stop it: a background subagent whose task is known.
    pub fn can_stop(&self) -> bool {
        self.is_running() && self.background && self.task_id.is_some()
    }

    fn end(&mut self, status: SubagentStatus, now: Instant) {
        if self.is_running() {
            self.status = status;
            self.ended = Some(now);
            self.flush_stream();
        }
    }

    fn flush_stream(&mut self) {
        if let Some((kind, text)) = self.streaming.take()
            && !text.trim().is_empty()
        {
            self.steps.push(match kind {
                StreamKind::Text => Step::Text(text),
                StreamKind::Thinking => Step::Thinking(text),
            });
        }
    }
}

/// The session's subagents since its process started, oldest first.
#[derive(Default)]
pub struct Subagents {
    list: Vec<Subagent>,
    by_launch: HashMap<String, usize>,
    /// Subagents' tool calls, by id: the subagent that made each.
    tool_owner: HashMap<String, usize>,
    /// The harness's background tasks, as it last listed them.
    tasks: Vec<BackgroundTask>,
    /// Background tasks that ended lately, the newest last.
    ended_tasks: Vec<BackgroundTask>,
}

/// `0:48`, `3:10`, `1:02:05`: how long a subagent has run.
pub fn clock(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// `0.2s`, `38s`, `2:15`: how long a tool call took.
pub fn short_duration(d: Duration) -> String {
    let secs = d.as_secs_f32();
    if secs < 10. {
        format!("{secs:.1}s")
    } else if secs < 60. {
        format!("{}s", d.as_secs())
    } else {
        clock(d)
    }
}

/// A tool's name without its MCP server: `mcp__github__search` is `search`.
pub fn short_tool_name(name: &str) -> &str {
    match name.strip_prefix("mcp__") {
        Some(rest) => rest.split_once("__").map_or(rest, |(_, tool)| tool),
        None => name,
    }
}

/// Lines a write or edit call adds and removes, when it says.
pub fn line_changes(name: &str, input: &Value) -> Option<(usize, usize)> {
    let lines = |k: &str| input[k].as_str().map(|s| s.lines().count());
    match name {
        "Write" => Some((lines("content")?, 0)),
        "Edit" => Some((lines("new_string")?, lines("old_string")?)),
        _ => None,
    }
}

/// Whether tool `name` launches a subagent.
pub fn launches(name: &str) -> bool {
    matches!(name, "Task" | "Agent")
}

fn text(v: &Value) -> Option<String> {
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn kept(content: &str) -> String {
    if content.len() <= OUTPUT_KEPT {
        return content.to_string();
    }
    let mut end = OUTPUT_KEPT;
    while !content.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n…", &content[..end])
}

/// Whether background task `task` runs subagent `agent`: the task the
/// launch result named, else an agent task asked the same.
fn task_of(agent: &Subagent, task: &BackgroundTask) -> bool {
    agent.agent_id.as_deref() == Some(task.id.as_str())
        || (task.kind.contains("agent")
            && !agent.description.is_empty()
            && task.description == agent.description)
}

/// The agent id a background launch's result names (`agentId: …`).
fn agent_id(result: &str) -> Option<String> {
    let at = result.find("agentId:")?;
    let rest = result[at + "agentId:".len()..].trim_start();
    let id: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    (!id.is_empty()).then_some(id)
}

impl Subagents {
    pub fn list(&self) -> &[Subagent] {
        &self.list
    }

    pub fn get(&self, launch_id: &str) -> Option<&Subagent> {
        self.by_launch.get(launch_id).map(|&ix| &self.list[ix])
    }

    pub fn running(&self) -> usize {
        self.list.iter().filter(|s| s.is_running()).count()
    }

    pub fn clear(&mut self) {
        self.list.clear();
        self.by_launch.clear();
        self.tool_owner.clear();
        self.forget_tasks();
    }

    /// Forgets the harness's background tasks, which ended with its process
    /// or belong to a conversation gone: a later subagent can't claim one.
    fn forget_tasks(&mut self) {
        self.tasks.clear();
        self.ended_tasks.clear();
    }

    fn of(&mut self, launch_id: &str) -> Option<&mut Subagent> {
        let ix = *self.by_launch.get(launch_id)?;
        Some(&mut self.list[ix])
    }

    /// Tool call `id` named `name` started, by the subagent `parent` when
    /// it's a subagent's; it launches one when `name` does.
    fn tool_use(
        &mut self,
        parent: Option<&str>,
        id: &str,
        name: &str,
        input: &Value,
        turn: u64,
        now: Instant,
    ) {
        if let Some(parent) = parent
            && let Some(&ix) = self.by_launch.get(parent)
        {
            let agent = &mut self.list[ix];
            agent.flush_stream();
            agent.steps.push(Step::Tool(ToolStep {
                id: id.to_string(),
                name: name.to_string(),
                input: input.clone(),
                result: None,
                is_error: false,
                started: now,
                ended: None,
            }));
            self.tool_owner.insert(id.to_string(), ix);
        }
        if !launches(name) || self.by_launch.contains_key(id) {
            return;
        }
        let kind = text(&input["subagent_type"]).unwrap_or_default();
        let prompt = text(&input["prompt"]).unwrap_or_default();
        let description = text(&input["description"])
            .or_else(|| prompt.lines().next().map(|l| l.chars().take(80).collect()))
            .unwrap_or_default();
        self.by_launch.insert(id.to_string(), self.list.len());
        self.list.push(Subagent {
            launch_id: id.to_string(),
            parent: parent.map(str::to_string),
            kind,
            description,
            prompt,
            model: text(&input["model"]),
            background: false,
            task_id: None,
            agent_id: None,
            turn,
            started: now,
            ended: None,
            status: SubagentStatus::Running,
            steps: Vec::new(),
            streaming: None,
            tokens: 0,
            result: None,
        });
    }

    /// An assistant message arrived, of the subagent `parent` when it's a
    /// subagent's.
    pub fn assistant(
        &mut self,
        parent: Option<&str>,
        content: &[ContentBlock],
        turn: u64,
        now: Instant,
    ) {
        for block in content {
            match block {
                ContentBlock::ToolUse { id, name, input } => {
                    let known = parent.is_some_and(|p| self.by_launch.contains_key(p));
                    if known || launches(name) {
                        self.tool_use(parent, id, name, input, turn, now);
                    }
                }
                ContentBlock::Text(t) | ContentBlock::Thinking(t) => {
                    let Some(agent) = parent.and_then(|p| self.of(p)) else {
                        continue;
                    };
                    agent.streaming = None;
                    if !t.trim().is_empty() {
                        agent.steps.push(match block {
                            ContentBlock::Text(_) => Step::Text(t.clone()),
                            _ => Step::Thinking(t.clone()),
                        });
                    }
                }
            }
        }
    }

    /// Streamed text or thinking of the subagent `parent`; whether it's a
    /// subagent Girard follows.
    pub fn delta(&mut self, parent: &str, kind: StreamKind, delta: &str) -> bool {
        let Some(agent) = self.of(parent) else {
            return false;
        };
        match &mut agent.streaming {
            Some((k, text)) if *k == kind => text.push_str(delta),
            _ => {
                agent.flush_stream();
                agent.streaming = Some((kind, delta.to_string()));
            }
        }
        true
    }

    /// The subagent `parent` began a new message: what it streamed is
    /// replaced by the message itself.
    pub fn message_start(&mut self, parent: &str) {
        if let Some(agent) = self.of(parent) {
            agent.streaming = None;
        }
    }

    /// Output tokens of the subagent `parent`; whether it's a subagent
    /// Girard follows.
    pub fn tokens(&mut self, parent: &str, tokens: u64) -> bool {
        let Some(agent) = self.of(parent) else {
            return false;
        };
        agent.tokens += tokens;
        true
    }

    /// The result of tool call `id`: a subagent's call, or a launcher's.
    /// A launcher's ends its subagent, unless it says the subagent went on
    /// in the background (whatever the call asked for).
    pub fn tool_result(&mut self, id: &str, content: &str, is_error: bool, now: Instant) {
        if let Some(&ix) = self.tool_owner.get(id)
            && let Some(Step::Tool(step)) = self.list[ix]
                .steps
                .iter_mut()
                .rev()
                .find(|s| matches!(s, Step::Tool(t) if t.id == id))
        {
            step.result = Some(kept(content));
            step.is_error = is_error;
            step.ended = Some(now);
        }
        let Some(agent) = self.of(id) else {
            return;
        };
        let named = agent_id(content);
        let launched = !is_error
            && (content.trim_start().starts_with("Async agent launched") || named.is_some());
        if launched {
            agent.background = true;
            agent.agent_id = named;
            self.match_tasks(now);
        } else {
            agent.result = Some(kept(content));
            let status = if is_error {
                SubagentStatus::Failed
            } else {
                SubagentStatus::Done
            };
            agent.end(status, now);
        }
    }

    /// The harness's background tasks now: a background subagent learns
    /// its task, and ends when its task does. The list may come before the
    /// launch's result says the subagent went to the background, so the
    /// tasks are kept for it, and those that ended too.
    pub fn background_tasks(&mut self, tasks: &[BackgroundTask], now: Instant) {
        let gone = self
            .tasks
            .iter()
            .filter(|t| !tasks.iter().any(|now| now.id == t.id))
            .cloned();
        self.ended_tasks.extend(gone);
        let over = self.ended_tasks.len().saturating_sub(ENDED_KEPT);
        self.ended_tasks.drain(..over);
        self.tasks = tasks.to_vec();
        self.match_tasks(now);
    }

    /// Gives running background subagents their tasks, and ends those whose
    /// task ended.
    fn match_tasks(&mut self, now: Instant) {
        for ix in 0..self.list.len() {
            let agent = &self.list[ix];
            if !agent.background || !agent.is_running() {
                continue;
            }
            if agent.task_id.is_none() {
                let claimed: Vec<&str> = self
                    .list
                    .iter()
                    .filter_map(|a| a.task_id.as_deref())
                    .collect();
                let task = self
                    .tasks
                    .iter()
                    .chain(self.ended_tasks.iter())
                    .filter(|t| !claimed.contains(&t.id.as_str()))
                    .find(|t| task_of(agent, t))
                    .map(|t| t.id.clone());
                if let Some(task) = task {
                    self.list[ix].task_id = Some(task);
                }
            }
            let agent = &mut self.list[ix];
            if let Some(task) = &agent.task_id
                && !self.tasks.iter().any(|t| &t.id == task)
            {
                agent.end(SubagentStatus::Done, now);
            }
        }
    }

    /// Stop was asked of the subagent `launch_id`: its task, when Stop can
    /// stop it.
    pub fn stoppable_task(&self, launch_id: &str) -> Option<String> {
        self.get(launch_id)
            .filter(|a| a.can_stop())
            .and_then(|a| a.task_id.clone())
    }

    /// The subagent `launch_id` was stopped.
    pub fn stopped(&mut self, launch_id: &str, now: Instant) {
        if let Some(agent) = self.of(launch_id) {
            agent.end(SubagentStatus::Stopped, now);
        }
    }

    /// The turn ended. Foreground subagents still running ended with it,
    /// stopped. Background ones run on until their task ends; one whose task
    /// Girard never found can't be followed, so it ends here too. A process
    /// that ended took them all, and its tasks.
    pub fn turn_ended(&mut self, process_ended: bool, now: Instant) {
        for agent in &mut self.list {
            if !agent.is_running() {
                continue;
            }
            if process_ended || !agent.background {
                agent.end(SubagentStatus::Stopped, now);
            } else if agent.task_id.is_none() {
                agent.end(SubagentStatus::Done, now);
            }
        }
        if process_ended {
            self.forget_tasks();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn launch(id: &str, input: Value) -> ContentBlock {
        ContentBlock::ToolUse {
            id: id.into(),
            name: "Agent".into(),
            input,
        }
    }

    fn tool(id: &str, name: &str, input: Value) -> ContentBlock {
        ContentBlock::ToolUse {
            id: id.into(),
            name: name.into(),
            input,
        }
    }

    #[test]
    fn a_foreground_subagent_runs_and_returns() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[launch(
                "t1",
                json!({"subagent_type": "Explore", "description": "Find checks", "prompt": "Find where tokens are checked"}),
            )],
            3,
            now,
        );
        assert_eq!(s.running(), 1);
        s.assistant(
            Some("t1"),
            &[ContentBlock::Thinking("Look in auth".into())],
            3,
            now,
        );
        s.assistant(
            Some("t1"),
            &[tool("g1", "Grep", json!({"pattern": "session_token"}))],
            3,
            now,
        );
        s.tool_result("g1", "middleware.rs:12", false, now);
        s.assistant(Some("t1"), &[ContentBlock::Text("Found it".into())], 3, now);
        s.tokens("t1", 120);
        s.tool_result("t1", "It's in middleware.rs", false, now);

        let a = s.get("t1").unwrap();
        assert_eq!(a.status, SubagentStatus::Done);
        assert_eq!(a.label(), "Explore");
        assert_eq!(a.turn, 3);
        assert_eq!(a.tokens, 120);
        assert_eq!(a.tool_count(), 1);
        assert_eq!(
            a.last_tools(3)[0].result.as_deref(),
            Some("middleware.rs:12")
        );
        assert_eq!(a.steps.len(), 3);
        assert_eq!(a.result.as_deref(), Some("It's in middleware.rs"));
        assert!(!a.can_stop());
    }

    #[test]
    fn streamed_text_becomes_a_step_once() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(None, &[launch("t1", json!({"prompt": "go"}))], 1, now);
        s.delta("t1", StreamKind::Thinking, "Hm");
        s.delta("t1", StreamKind::Thinking, "m");
        assert_eq!(
            s.get("t1").unwrap().streaming,
            Some((StreamKind::Thinking, "Hmm".into()))
        );
        s.message_start("t1");
        s.assistant(Some("t1"), &[ContentBlock::Thinking("Hmm".into())], 1, now);
        let a = s.get("t1").unwrap();
        assert_eq!(a.steps, vec![Step::Thinking("Hmm".into())]);
        assert!(a.streaming.is_none());
    }

    #[test]
    fn a_failed_launch_fails() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(None, &[launch("t1", json!({"prompt": "go"}))], 1, now);
        s.tool_result("t1", "There is no agent named Nope.", true, now);
        assert_eq!(s.get("t1").unwrap().status, SubagentStatus::Failed);
        assert_eq!(s.running(), 0);
    }

    #[test]
    fn a_background_subagent_finds_its_task_and_can_stop() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[launch(
                "t1",
                json!({"description": "Write expiry tests", "prompt": "…", "run_in_background": true}),
            )],
            1,
            now,
        );
        s.tool_result(
            "t1",
            "Async agent launched successfully.\nagentId: a7f3 (use it to check)",
            false,
            now,
        );
        let a = s.get("t1").unwrap();
        assert!(a.is_running() && a.background);
        assert!(!a.can_stop());
        let task = BackgroundTask {
            id: "a7f3".into(),
            kind: "local_agent".into(),
            description: "something else".into(),
        };
        s.background_tasks(std::slice::from_ref(&task), now);
        assert_eq!(s.stoppable_task("t1").as_deref(), Some("a7f3"));
        // The turn ends; the subagent runs on.
        s.turn_ended(false, now);
        assert!(s.get("t1").unwrap().is_running());
        // Its task ends: so does it.
        s.background_tasks(&[], now);
        assert_eq!(s.get("t1").unwrap().status, SubagentStatus::Done);
        assert_eq!(s.stoppable_task("t1"), None);
    }

    #[test]
    fn a_background_task_matches_by_description_without_an_agent_id() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[launch(
                "t1",
                json!({"description": "Write tests", "prompt": "…", "run_in_background": true}),
            )],
            1,
            now,
        );
        s.tool_result("t1", "Async agent launched successfully.", false, now);
        s.background_tasks(
            &[BackgroundTask {
                id: "bash1".into(),
                kind: "local_bash".into(),
                description: "Write tests".into(),
            }],
            now,
        );
        assert_eq!(s.stoppable_task("t1"), None);
        s.background_tasks(
            &[BackgroundTask {
                id: "task9".into(),
                kind: "local_agent".into(),
                description: "Write tests".into(),
            }],
            now,
        );
        assert_eq!(s.stoppable_task("t1").as_deref(), Some("task9"));
    }

    #[test]
    fn a_task_listed_before_the_launch_result_still_matches() {
        // Claude Code may send a subagent to the background by itself, and
        // list its task before the launch's result says so.
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[launch(
                "t1",
                json!({"description": "List files", "prompt": "…"}),
            )],
            1,
            now,
        );
        let task = BackgroundTask {
            id: "a1".into(),
            kind: "local_agent".into(),
            description: "List files".into(),
        };
        s.background_tasks(std::slice::from_ref(&task), now);
        s.tool_result(
            "t1",
            "Async agent launched successfully.\nagentId: a1",
            false,
            now,
        );
        assert_eq!(s.stoppable_task("t1").as_deref(), Some("a1"));
        s.background_tasks(&[], now);
        assert_eq!(s.get("t1").unwrap().status, SubagentStatus::Done);

        // Its task may even have ended by then.
        s.assistant(
            None,
            &[launch("t2", json!({"description": "Quick", "prompt": "…"}))],
            1,
            now,
        );
        let quick = BackgroundTask {
            id: "a2".into(),
            kind: "local_agent".into(),
            description: "Quick".into(),
        };
        s.background_tasks(std::slice::from_ref(&quick), now);
        s.background_tasks(&[], now);
        s.tool_result("t2", "Async agent launched successfully.", false, now);
        assert_eq!(s.get("t2").unwrap().status, SubagentStatus::Done);
    }

    #[test]
    fn asking_for_the_background_doesnt_make_a_subagent_background() {
        // A harness that ignores `run_in_background` returns the answer.
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[launch(
                "t1",
                json!({"prompt": "go", "run_in_background": true}),
            )],
            1,
            now,
        );
        s.tool_result("t1", "Here is the answer", false, now);
        let a = s.get("t1").unwrap();
        assert_eq!(a.status, SubagentStatus::Done);
        assert!(!a.background);
        assert_eq!(a.result.as_deref(), Some("Here is the answer"));
    }

    #[test]
    fn a_background_subagent_without_a_task_ends_with_its_turn() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[launch("t1", json!({"description": "A", "prompt": "go"}))],
            1,
            now,
        );
        s.tool_result("t1", "Async agent launched successfully.", false, now);
        assert!(s.get("t1").unwrap().is_running());
        s.turn_ended(false, now);
        assert_eq!(s.get("t1").unwrap().status, SubagentStatus::Done);
    }

    #[test]
    fn tasks_of_an_ended_process_or_cleared_conversation_are_forgotten() {
        let now = Instant::now();
        let task = BackgroundTask {
            id: "old".into(),
            kind: "local_agent".into(),
            description: "Write tests".into(),
        };
        for clear in [false, true] {
            let mut s = Subagents::default();
            s.background_tasks(std::slice::from_ref(&task), now);
            if clear {
                s.clear();
            } else {
                s.turn_ended(true, now);
            }
            s.assistant(
                None,
                &[launch(
                    "t2",
                    json!({"description": "Write tests", "prompt": "…"}),
                )],
                2,
                now,
            );
            s.tool_result("t2", "Async agent launched successfully.", false, now);
            assert_eq!(s.get("t2").unwrap().task_id, None);
            // The new process's tasks don't end it for an old task's absence.
            s.background_tasks(&[], now);
            assert!(s.get("t2").unwrap().is_running());
        }
    }

    #[test]
    fn an_interrupted_turn_stops_foreground_subagents() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(None, &[launch("t1", json!({"prompt": "go"}))], 1, now);
        s.delta("t1", StreamKind::Text, "half a thought");
        s.turn_ended(false, now);
        let a = s.get("t1").unwrap();
        assert_eq!(a.status, SubagentStatus::Stopped);
        assert_eq!(a.steps, vec![Step::Text("half a thought".into())]);
    }

    #[test]
    fn launches_without_nested_events_still_show() {
        // Copilot CLI reports no parent ids: the launcher alone.
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[tool(
                "c1",
                "Task",
                json!({"description": "Review", "prompt": "Review it"}),
            )],
            1,
            now,
        );
        s.tool_result("c1", "Looks good", false, now);
        let a = s.get("c1").unwrap();
        assert_eq!(a.label(), "Review");
        assert!(a.steps.is_empty());
        assert_eq!(a.status, SubagentStatus::Done);
    }

    #[test]
    fn nested_subagents_know_their_parent() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(None, &[launch("t1", json!({"prompt": "go"}))], 1, now);
        s.assistant(
            Some("t1"),
            &[launch(
                "t2",
                json!({"description": "Fixture helper", "prompt": "help"}),
            )],
            1,
            now,
        );
        assert_eq!(s.list().len(), 2);
        assert_eq!(s.get("t2").unwrap().parent.as_deref(), Some("t1"));
        assert_eq!(s.get("t1").unwrap().tool_count(), 1);
    }

    #[test]
    fn the_label_falls_back_to_the_description() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(
            None,
            &[launch(
                "t1",
                json!({"subagent_type": "general-purpose", "description": "Write expiry tests", "prompt": "…"}),
            )],
            1,
            now,
        );
        s.assistant(None, &[launch("t2", json!({}))], 1, now);
        assert_eq!(s.get("t1").unwrap().label(), "Write expiry tests");
        assert_eq!(s.get("t2").unwrap().label(), "Subagent");
    }

    #[test]
    fn durations_read_as_clocks() {
        assert_eq!(clock(Duration::from_secs(48)), "0:48");
        assert_eq!(clock(Duration::from_secs(190)), "3:10");
        assert_eq!(clock(Duration::from_secs(3725)), "1:02:05");
        assert_eq!(short_duration(Duration::from_millis(230)), "0.2s");
        assert_eq!(short_duration(Duration::from_secs(38)), "38s");
        assert_eq!(short_tool_name("mcp__github__search"), "search");
        assert_eq!(short_tool_name("Grep"), "Grep");
    }

    #[test]
    fn files_edited_counts_each_file_once() {
        let now = Instant::now();
        let mut s = Subagents::default();
        s.assistant(None, &[launch("t1", json!({"prompt": "go"}))], 1, now);
        s.assistant(
            Some("t1"),
            &[
                tool("e1", "Write", json!({"file_path": "a.rs"})),
                tool("e2", "Edit", json!({"file_path": "a.rs"})),
                tool("e3", "Edit", json!({"file_path": "b.rs"})),
                tool("r1", "Read", json!({"file_path": "c.rs"})),
            ],
            1,
            now,
        );
        assert_eq!(s.get("t1").unwrap().files_edited(), 2);
    }
}
