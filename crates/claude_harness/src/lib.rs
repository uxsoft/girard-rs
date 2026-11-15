//! Drives the Claude Code CLI over its stream-json protocol.
//!
//! Each [`ClaudeProcess`] is one `claude -p --input-format stream-json
//! --output-format stream-json` child. User turns and control requests
//! (interrupt, permission mode, model) are written to stdin; output lines are
//! parsed into [`agent_core::Event`]s and delivered on a runtime-agnostic channel.
//! [`ClaudeHarness`] exposes it through the generic [`agent_core::Harness`].

mod diagnostics;
mod harness;
mod parse;
mod process;

pub use diagnostics::log_auth_failure;
pub use harness::ClaudeHarness;
pub use process::{ClaudeProcess, ModelEndpoint, PermissionMode, SpawnOptions};
