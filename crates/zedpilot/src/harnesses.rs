//! The coding-agent CLIs Wisp can drive, and whether they're installed.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, OnceLock, PoisonError, RwLock},
};

use agent_core::{Harness, HarnessKind};

fn all() -> &'static [Arc<dyn Harness>] {
    static ALL: OnceLock<Vec<Arc<dyn Harness>>> = OnceLock::new();
    ALL.get_or_init(|| {
        vec![
            Arc::new(claude_harness::ClaudeHarness),
            Arc::new(codex_harness::CodexHarness),
            Arc::new(copilot_harness::CopilotHarness),
        ]
    })
}

pub fn get(kind: HarnessKind) -> Arc<dyn Harness> {
    all()
        .iter()
        .find(|h| h.kind() == kind)
        .cloned()
        .expect("every harness kind is registered")
}

fn binaries() -> &'static RwLock<HashMap<HarnessKind, Option<PathBuf>>> {
    static BINARIES: OnceLock<RwLock<HashMap<HarnessKind, Option<PathBuf>>>> = OnceLock::new();
    BINARIES.get_or_init(|| RwLock::new(scan()))
}

fn scan() -> HashMap<HarnessKind, Option<PathBuf>> {
    all().iter().map(|h| (h.kind(), h.binary())).collect()
}

/// Where the harness's CLI is installed (looked up once, see [`rescan`]).
pub fn binary(kind: HarnessKind) -> Option<PathBuf> {
    binaries()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&kind)
        .cloned()
        .flatten()
}

/// Looks for the CLIs again, e.g. after the user installed one.
pub fn rescan() {
    *binaries().write().unwrap_or_else(PoisonError::into_inner) = scan();
}

/// How to install a missing CLI.
pub fn install_hint(kind: HarnessKind) -> &'static str {
    match kind {
        HarnessKind::ClaudeCode => {
            "Install with `npm i -g @anthropic-ai/claude-code` (or `mise install` in the Wisp repo), or set ZEDPILOT_CLAUDE_PATH."
        }
        HarnessKind::Codex => {
            "Install with `npm i -g @openai/codex` (or `mise install` in the Wisp repo), or set ZEDPILOT_CODEX_PATH."
        }
        HarnessKind::CopilotCli => {
            "Install with `npm i -g @github/copilot` (or `mise install` in the Wisp repo), or set ZEDPILOT_COPILOT_PATH."
        }
    }
}

/// The label of `mode` in `kind`'s modes, or the id itself.
pub fn mode_label(kind: HarnessKind, mode: &str) -> String {
    get(kind)
        .modes()
        .into_iter()
        .find(|m| m.id == mode)
        .map_or_else(|| mode.to_string(), |m| m.label)
}
