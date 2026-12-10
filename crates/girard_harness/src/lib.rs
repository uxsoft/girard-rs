//! Girard's own agent harness. It runs inside the app, calls models through
//! the gateway's in-process client, and gives the model a shell, its own
//! context and a meter (see `docs/girard-harness.md`).

use agent_core::{AgentProcess, EventStream, Harness, HarnessKind, ModeInfo, SpawnRequest};
use anyhow::{Result, bail};

pub const MANUAL: &str = "manual";
pub const AUTO: &str = "auto";
pub const PLAN: &str = "plan";
pub const FULL_ACCESS: &str = "full-access";

/// How a turn that failed because the provider refused the credentials
/// starts its message.
pub const AUTH_FAILED: &str = "The provider refused the sign-in";

pub struct GirardHarness;

impl Harness for GirardHarness {
    fn kind(&self) -> HarnessKind {
        HarnessKind::Girard
    }

    fn modes(&self) -> Vec<ModeInfo> {
        vec![
            ModeInfo::new(MANUAL, "Manual", "Asks before commands that change things"),
            ModeInfo::new(
                AUTO,
                "Auto",
                "Girard reviews each command and asks only when unsure",
            ),
            ModeInfo::new(PLAN, "Plan", "Read-only; proposes a plan for approval"),
            ModeInfo::new(
                FULL_ACCESS,
                "Full access",
                "Runs every command without asking",
            ),
        ]
    }

    fn plan_mode(&self) -> Option<String> {
        Some(PLAN.into())
    }

    fn spawn(&self, _req: SpawnRequest) -> Result<(Box<dyn AgentProcess>, EventStream)> {
        bail!("Girard's harness isn't ready yet")
    }
}
