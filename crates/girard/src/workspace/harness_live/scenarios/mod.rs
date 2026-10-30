//! The scenarios, by area. Each checks Girard-side effects and the
//! conversation's items, not the wording of the agent's replies.

pub(super) mod cards;
pub(super) mod core;
pub(super) mod flows;
pub(super) mod girard_tools;
pub(super) mod mcp;
pub(super) mod permissions;

use super::Scenario;

/// Why Codex behind Girard's gateway has no MCP tools: Girard's, the
/// browser's or the user's.
const CODEX_NO_MCP: &str = "behind Girard's gateway Codex gets no MCP tools: it sends them as Responses \
     `namespace` tools, which the gateway drops (gateway/src/wire/responses.rs, `tool_of`)";

/// Why Codex behind Girard's gateway can't start subagents.
const CODEX_NO_AGENTS: &str = "behind Girard's gateway Codex can't start subagents: its multi-agent tools \
     are a Responses `namespace` tool, which the gateway drops (gateway/src/wire/responses.rs, `tool_of`)";

/// Why Copilot CLI's calls of Girard's read-only tools lose their names.
const COPILOT_READ_KIND: &str = "Copilot sends Girard's read-only tools as ACP kind `read` or `search`, \
     which Girard names Read or Grep, losing the tool's name (copilot_harness/src/items.rs:61-66)";

pub(super) const GROUPS: &[&[Scenario]] = &[
    core::ALL,
    permissions::ALL,
    cards::ALL,
    girard_tools::ALL,
    mcp::ALL,
    flows::ALL,
];
