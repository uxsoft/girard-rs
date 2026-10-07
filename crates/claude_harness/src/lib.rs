//! Drives the Claude Code CLI over its stream-json protocol.
//!
//! Each [`ClaudeProcess`] is one `claude -p --input-format stream-json
//! --output-format stream-json` child. User turns and control requests
//! (interrupt, permission mode, model) are written to stdin; output lines are
//! parsed into [`Event`]s and delivered on a runtime-agnostic channel.

mod events;
mod process;

pub use events::{
    ContentBlock, Event, PermissionRequest, ResultInfo, SlashCommand, ToolResult, Usage,
};
pub use process::{
    ClaudeProcess, PermissionDecision, PermissionMode, ProxyEndpoint, SpawnOptions,
    find_claude_binary,
};
