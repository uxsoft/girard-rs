//! Sub-agents (the `Task` tool) and code reviews.
//!
//! A sub-agent gets a fresh conversation with the task it was handed and
//! the same tools, less those that talk to the user or start more agents.
//! Everything it does shows nested under the call that started it, and its
//! last reply is the call's result.

use std::sync::Arc;

use agent_core::Event;
use model_gateway::ir;
use serde_json::Value;

use crate::{
    agent::{self, Ctx, Failure},
    process::CancelToken,
    tools::ToolOutput,
};

/// The most model requests a sub-agent makes.
const MAX_ROUNDS: u32 = 200;

fn system_prompt(ctx: &Ctx, extra: Option<&str>) -> String {
    let env = &ctx.env;
    let mut prompt = format!(
        "You are a sub-agent in Girard, working on a task another agent handed you. Your working directory is {}. You act through the `bash` tool (each call runs `bash -lc <command>`; you set its timeout with `timeout_s`). Replying without a tool call ends your work: that reply is all the other agent sees, so make it the complete answer it needs.",
        env.cwd.display()
    );
    for (path, text) in &ctx.project_instructions {
        prompt.push_str(&format!(
            "\n\n# Instructions from {}\n\n{}",
            path.display(),
            text.trim()
        ));
    }
    if let Some(extra) = extra {
        prompt.push_str("\n\n");
        prompt.push_str(extra.trim());
    }
    prompt
}

/// Runs the `Task` call `call_id`: a sub-agent on `args.prompt`.
pub async fn run(ctx: &Arc<Ctx>, call_id: &str, args: &Value, token: &CancelToken) -> ToolOutput {
    let Some(task) = args["prompt"].as_str().filter(|p| !p.trim().is_empty()) else {
        return ToolOutput::error("`prompt` is missing.");
    };
    let kind = args["subagent_type"].as_str();
    let extra = kind.and_then(|k| {
        ctx.agents
            .iter()
            .find(|(name, ..)| name == k)
            .map(|(_, _, prompt)| prompt.as_str())
    });
    if let Some(kind) = kind
        && extra.is_none()
        && kind != "general-purpose"
    {
        return ToolOutput::error(format!("There is no agent named {kind}."));
    }
    let system = system_prompt(ctx, extra);
    let mut history = vec![ir::Message::new(ir::Role::User, vec![ir::Part::text(task)])];
    let mut last_text = String::new();
    for _ in 0..MAX_ROUNDS {
        let live = ctx.shared.live();
        let tools = agent::tool_specs(ctx, &live.mode, true);
        let req = ir::Request {
            model: live.model.clone(),
            system: vec![ir::Part::text(system.clone())],
            messages: history.clone(),
            tools,
            reasoning: live.effort.clone().map(|effort| ir::Reasoning {
                effort: Some(effort),
                budget: None,
                summary: true,
            }),
            stream: true,
            ..Default::default()
        };
        let reply =
            match agent::stream_reply(ctx, &req, Some(call_id), live.effort.is_some(), token).await
            {
                Ok(reply) => reply,
                Err(Failure::Interrupted) => {
                    return ToolOutput {
                        interrupt: true,
                        ..ToolOutput::error("Stopped by the user.")
                    };
                }
                Err(Failure::Error(e)) => {
                    return ToolOutput::error(format!("The sub-agent failed: {}", e.message));
                }
            };
        ctx.record(&live.model, &reply.usage);
        agent::emit_reply(ctx, &reply, Some(call_id));
        let text = reply.text();
        if !text.trim().is_empty() {
            last_text = text;
        }
        let calls = reply.calls();
        history.push(ir::Message::new(ir::Role::Assistant, reply.parts));
        if calls.is_empty() {
            return ToolOutput::ok(if last_text.trim().is_empty() {
                "The sub-agent finished without a reply.".to_string()
            } else {
                last_text
            });
        }
        let mut results = Vec::new();
        let mut shown = Vec::new();
        for call in &calls {
            let out = agent::run_tool(ctx, call, Some(call_id), token).await;
            shown.push(agent::shown(call, &out));
            results.push(agent::result_part(call, &out, None));
            if out.interrupt {
                token.cancel();
            }
        }
        ctx.shared.emit(Event::ToolResults {
            parent_tool_use_id: Some(call_id.to_string()),
            results: shown,
        });
        history.push(ir::Message::new(ir::Role::User, results));
        if token.is_cancelled() {
            return ToolOutput {
                interrupt: true,
                ..ToolOutput::error("Stopped by the user.")
            };
        }
    }
    ToolOutput::error(format!(
        "The sub-agent stopped after {MAX_ROUNDS} requests. Its last reply: {last_text}"
    ))
}

/// What `/code-review [target]` asks the agent to do: review the changes
/// and report each issue with `ReportFindings`, which Girard's review card
/// reads.
pub fn review_prompt(target: &str) -> String {
    let scope = if target.is_empty() {
        "Review the working tree's uncommitted changes (`git diff HEAD` and untracked files)."
    } else {
        target
    };
    format!(
        "{scope}\n\nThis is a code review. Look for bugs: logic errors, crashes, wrong edge cases, security problems and broken behaviour, not style. Read the changed code and what it calls, and check each suspected bug by reasoning through a concrete failing input; drop what you can't confirm. When you're done, call ReportFindings once with the confirmed findings, most severe first (an empty list if there are none), then reply with a one-line summary."
    )
}
