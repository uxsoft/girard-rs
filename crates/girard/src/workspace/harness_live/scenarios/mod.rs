//! The scenarios, by area. Each checks Girard-side effects and the
//! conversation's items, not the wording of the agent's replies.

pub(super) mod cards;
pub(super) mod core;
pub(super) mod flows;
pub(super) mod girard_tools;
pub(super) mod mcp;
pub(super) mod permissions;

use super::Scenario;

pub(super) const GROUPS: &[&[Scenario]] = &[
    core::ALL,
    permissions::ALL,
    cards::ALL,
    girard_tools::ALL,
    mcp::ALL,
    flows::ALL,
];
