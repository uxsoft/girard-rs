//! Drives the Claude Code CLI over its stream-json protocol.
//!
//! Each [`ClaudeProcess`] is one `claude -p --input-format stream-json
//! --output-format stream-json` child. User turns and control requests
//! (interrupt, permission mode, model) are written to stdin; output lines are
//! parsed into [`Event`]s and delivered on a runtime-agnostic channel.
//! [`ClaudeHarness`] exposes it through the generic [`agent_core::Harness`].

mod harness;
mod parse;
mod process;

pub use agent_core::{
    ContentBlock, Event, PermissionDecision, PermissionRequest, ResultInfo, SlashCommand,
    ToolResult, Usage,
};
pub use harness::ClaudeHarness;
pub use process::{
    ClaudeProcess, PermissionMode, ProxyEndpoint, SpawnOptions, find_claude_binary, find_tool,
};
