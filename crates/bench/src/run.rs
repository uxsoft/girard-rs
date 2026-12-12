//! Runs one task with one harness, headless, as Girard drives harnesses:
//! the same `Harness` trait, every permission and plan approved, questions
//! answered with their first option. Records what it took.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use agent_core::{
    AgentProcess, Binding, ContentBlock, ElicitationAction, Event, EventStream, Harness,
    HarnessKind, PermissionDecision,
};
use anyhow::{Context as _, Result};
use futures::StreamExt as _;
use providers::api_cost::TokenCount;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::tasks::Task;

/// One run's record, a line of `results.jsonl`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Row {
    pub exp: String,
    pub task: String,
    pub category: String,
    pub harness: String,
    pub profile: String,
    pub variant: String,
    pub model: String,
    pub round: u32,
    pub score: f64,
    /// Uncached input tokens.
    #[serde(rename = "in")]
    pub input: u64,
    pub cached: u64,
    pub cache_write: u64,
    pub out: u64,
    /// At list prices, in USD.
    pub cost: f64,
    pub wall_s: f64,
    pub turns: u64,
    pub tool_calls: u64,
    pub transcript_edits: u64,
    pub compactions: u64,
    /// Premium requests on Copilot: the prompts sent, times the model's
    /// multiplier.
    pub premium_requests: f64,
    pub error: Option<String>,
    pub at: chrono::DateTime<chrono::Utc>,
}

/// What a run is: the harness, how it reaches the model, and the knobs.
#[derive(Clone)]
pub struct Arm {
    pub harness: HarnessKind,
    pub binding: Binding,
    pub env: Vec<(String, String)>,
    pub model: String,
    /// The provider's models, as the app hands them to the harness.
    pub models: Vec<agent_core::ModelInfo>,
    pub effort: Option<String>,
    pub profile: String,
    pub variant: String,
    pub overrides: Option<String>,
    pub multiplier: f64,
    pub container: Option<agent_core::container::ContainerExec>,
}

pub fn harness(kind: HarnessKind) -> Arc<dyn Harness> {
    match kind {
        HarnessKind::ClaudeCode => Arc::new(claude_harness::ClaudeHarness),
        HarnessKind::Codex => Arc::new(codex_harness::CodexHarness),
        HarnessKind::CopilotCli => Arc::new(copilot_harness::CopilotHarness),
        HarnessKind::Girard => Arc::new(girard_harness::GirardHarness),
    }
}

/// The harness's mode that asks least.
fn free_mode(h: &dyn Harness) -> String {
    let modes: Vec<String> = h.modes().into_iter().map(|m| m.id).collect();
    [
        "full-access",
        "bypassPermissions",
        "autopilot",
        "acceptEdits",
    ]
    .into_iter()
    .find(|m| modes.iter().any(|id| id == m))
    .map(str::to_string)
    .unwrap_or_else(|| h.default_mode())
}

/// Answers a permission request as an unattended run does.
fn decide(tool: &str, input: &Value) -> PermissionDecision {
    let mut updated = input.clone();
    if tool == "AskUserQuestion" {
        let mut answers = serde_json::Map::new();
        for q in input["questions"].as_array().into_iter().flatten() {
            let first = q["options"][0]["label"]
                .as_str()
                .unwrap_or("Use your judgement");
            answers.insert(
                q["question"].as_str().unwrap_or_default().to_string(),
                json!(first),
            );
        }
        updated["answers"] = Value::Object(answers);
    }
    PermissionDecision::Allow {
        updated_input: updated,
    }
}

/// Runs `task` once with `arm`, in a fresh working copy under `scratch`.
pub async fn run_task(arm: &Arm, task: &Task, round: u32, exp: &str, scratch: &Path) -> Row {
    let mut row = Row {
        exp: exp.into(),
        task: task.id.clone(),
        category: task.category.clone(),
        harness: arm.harness.id().into(),
        profile: arm.profile.clone(),
        variant: arm.variant.clone(),
        model: arm.model.clone(),
        round,
        at: chrono::Utc::now(),
        ..Default::default()
    };
    let work = scratch.join(format!(
        "{}-{}-{round}-{}",
        task.id,
        arm.harness.id(),
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(e) = task.prepare(&work) {
        row.error = Some(format!("{e:#}"));
        return row;
    }
    let started = Instant::now();
    if let Err(e) = drive(arm, task, &work, scratch, &mut row).await {
        row.error = Some(format!("{e:#}"));
    }
    row.wall_s = started.elapsed().as_secs_f64();
    let (passed, out) = task.verify(&work);
    row.score = if passed { 1.0 } else { 0.0 };
    if !passed && row.error.is_none() {
        let tail: String = out.lines().rev().take(3).collect::<Vec<_>>().join(" | ");
        tracing::info!("{} failed its check: {tail}", task.id);
    }
    row.cost = price(arm, &row);
    row.premium_requests = arm.multiplier;
    let _ = std::fs::remove_dir_all(&work);
    row
}

/// Runs `task`'s prompt in `cwd` as it is, with no check: the run's record,
/// unscored (Harbor checks the container itself).
pub async fn exec(arm: &Arm, task: &Task, cwd: &Path, exp: &str) -> Row {
    let mut row = Row {
        exp: exp.into(),
        task: task.id.clone(),
        category: task.category.clone(),
        harness: arm.harness.id().into(),
        profile: arm.profile.clone(),
        variant: arm.variant.clone(),
        model: arm.model.clone(),
        round: 1,
        at: chrono::Utc::now(),
        ..Default::default()
    };
    let scratch = match tempfile::tempdir() {
        Ok(dir) => dir,
        Err(e) => {
            row.error = Some(e.to_string());
            return row;
        }
    };
    let started = Instant::now();
    if let Err(e) = drive(arm, task, cwd, scratch.path(), &mut row).await {
        row.error = Some(format!("{e:#}"));
    }
    row.wall_s = started.elapsed().as_secs_f64();
    row.cost = price(arm, &row);
    row.premium_requests = arm.multiplier;
    row
}

fn price(arm: &Arm, row: &Row) -> f64 {
    providers::api_cost::loaded_prices()
        .and_then(|p| p.get(&arm.model))
        .map_or(0., |price| {
            TokenCount {
                input: row.input,
                output: row.out,
                cache_read: row.cached,
                cache_write: row.cache_write,
                cache_write_1h: 0,
            }
            .cost(price)
        })
}

async fn drive(arm: &Arm, task: &Task, work: &Path, scratch: &Path, row: &mut Row) -> Result<()> {
    let h = harness(arm.harness);
    let mut env = arm.env.clone();
    env.push(("GIRARD_HARNESS_PROFILE".into(), arm.profile.clone()));
    if let Some(o) = &arm.overrides {
        env.push(("GIRARD_HARNESS_OVERRIDES".into(), o.clone()));
    }
    // Each run's CLI keeps its configuration to itself.
    let config = scratch.join(format!("config-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&config)?;
    if !arm.harness.spec().in_process {
        env.push((
            arm.harness.spec().config_env.into(),
            config.display().to_string(),
        ));
    }
    let req = agent_core::SpawnRequest {
        effort: arm.effort.clone(),
        default_effort: None,
        cwd: work.to_path_buf(),
        model: Some(arm.model.clone()),
        mode: free_mode(h.as_ref()),
        resume: None,
        binding: arm.binding.clone(),
        runtime_dir: config.join("run"),
        env,
        tags: vec![("GIRARD_SESSION_ID".into(), format!("bench-{}", task.id))],
        mcp_servers: Vec::new(),
        read_dirs: Vec::new(),
        container: arm.container.clone(),
        auto_by_girard: false,
        state_dir: config.join("harness"),
        models: arm.models.clone(),
    };
    let (process, mut events) = h.spawn(req).context("starting the harness")?;
    let deadline = Duration::from_secs(task.timeout_s);
    // Claude Code reports Init only once its first turn starts; the others
    // take the prompt once they have.
    let send_now = arm.harness == HarnessKind::ClaudeCode;
    let outcome = tokio::time::timeout(
        deadline,
        follow(&*process, &mut events, &task.prompt, send_now, row),
    )
    .await;
    process.kill();
    // Let it end before its folder goes.
    for _ in 0..50 {
        if process.ended() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(process);
    let _ = std::fs::remove_dir_all(&config);
    match outcome {
        Ok(result) => result,
        Err(_) => anyhow::bail!("timed out after {} s", task.timeout_s),
    }
}

/// How long a run waits, once a background task has ended, for the turn
/// the harness starts on it.
const AFTER_TASK: Duration = Duration::from_secs(30);

/// Sends the prompt and answers everything until the work is done: a turn's
/// result with no background work left.
async fn follow(
    process: &dyn AgentProcess,
    events: &mut EventStream,
    prompt: &str,
    send_now: bool,
    row: &mut Row,
) -> Result<()> {
    let mut sent = send_now;
    if send_now {
        process.send_user_message(prompt, &[]);
    }
    let mut background = 0usize;
    let mut finished = false;
    // A background task ended since the last turn: the harness starts a
    // turn of its own on it, a moment after the task leaves the list.
    let mut task_ended = false;
    loop {
        // After the last turn, background work may start another.
        let next = if finished {
            let wait = if background > 0 {
                Duration::from_secs(600)
            } else if task_ended {
                AFTER_TASK
            } else {
                return Ok(());
            };
            match tokio::time::timeout(wait, events.next()).await {
                Ok(e) => e,
                Err(_) => return Ok(()),
            }
        } else {
            events.next().await
        };
        let Some(event) = next else {
            anyhow::bail!("the harness's events ended");
        };
        match event {
            Event::Init { .. } if !sent => {
                sent = true;
                process.send_user_message(prompt, &[]);
            }
            Event::PermissionRequest(req) => {
                process.respond_permission(&req.request_id, decide(&req.tool_name, &req.input));
            }
            Event::Elicitation(e) => {
                process.respond_elicitation(&e.request_id, ElicitationAction::Decline, None);
            }
            Event::Assistant { content, .. } => {
                row.tool_calls += content
                    .iter()
                    .filter(|b| matches!(b, ContentBlock::ToolUse { .. }))
                    .count() as u64;
            }
            Event::System { subtype, .. } if subtype == "transcript_edited" => {
                row.transcript_edits += 1
            }
            Event::System { subtype, .. } if subtype == "compact_boundary" => row.compactions += 1,
            Event::BackgroundTasks(tasks) => {
                task_ended |= tasks.len() < background;
                background = tasks.len();
            }
            Event::System { subtype, .. } if subtype == "task_notification" => task_ended = true,
            Event::TurnStarted => {
                finished = false;
                task_ended = false;
            }
            Event::Result(info) => {
                row.input += info.usage.input_tokens;
                row.out += info.usage.output_tokens;
                row.cached += info.usage.cache_read_input_tokens;
                row.cache_write += info.usage.cache_creation_input_tokens;
                row.turns += info.num_turns;
                if info.is_error {
                    row.error = info.result.clone().or(Some("the turn failed".into()));
                }
                finished = true;
            }
            Event::Exited { code, .. } => {
                if !finished {
                    anyhow::bail!("the harness exited ({code:?})");
                }
                return Ok(());
            }
            _ => {}
        }
    }
}

/// `results.jsonl` in `out`.
pub fn results_path(out: &Path) -> PathBuf {
    out.join("results.jsonl")
}

pub fn append(out: &Path, row: &Row) -> Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(out)?;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(results_path(out))?;
    writeln!(f, "{}", serde_json::to_string(row)?)?;
    Ok(())
}
