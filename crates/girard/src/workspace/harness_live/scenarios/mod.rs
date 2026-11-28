//! The scenarios, by area. Each checks Girard-side effects and the
//! conversation's items, not the wording of the agent's replies.

pub(super) mod cards;
pub(super) mod core;
pub(super) mod flows;
pub(super) mod girard_tools;
pub(super) mod mcp;
pub(super) mod permissions;

use super::Scenario;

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
