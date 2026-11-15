//! The coding-agent CLIs Girard can drive, and whether they're installed.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, OnceLock, PoisonError, RwLock},
};

use agent_core::{Harness, HarnessKind, ModeInfo};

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

/// `kind`'s modes without those the session's model refuses
/// (`unsupported`, see [`agent_core::ModelInfo::unsupported_modes`]).
pub fn modes_for(kind: HarnessKind, unsupported: &[String]) -> Vec<ModeInfo> {
    get(kind)
        .modes()
        .into_iter()
        .filter(|m| !unsupported.contains(&m.id))
        .collect()
}

/// The mode a new session starts in: `kind`'s default, or its first mode
/// when the model refuses the default.
pub fn default_mode_for(kind: HarnessKind, unsupported: &[String]) -> String {
    let default = get(kind).default_mode();
    if !unsupported.contains(&default) {
        return default;
    }
    modes_for(kind, unsupported)
        .into_iter()
        .next()
        .map_or(default, |m| m.id)
}

/// `mode`, or the default when the model refuses it.
pub fn fit_mode(kind: HarnessKind, mode: &str, unsupported: &[String]) -> String {
    if unsupported.iter().any(|m| m == mode) {
        default_mode_for(kind, unsupported)
    } else {
        mode.to_string()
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

/// The provider the harness reaches with its own sign-in.
pub fn own_provider(kind: HarnessKind) -> &'static str {
    match kind {
        HarnessKind::ClaudeCode => providers::CLAUDE_ID,
        HarnessKind::Codex => providers::CHATGPT_ID,
        HarnessKind::CopilotCli => providers::COPILOT_ID,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_without_auto_default_to_manual() {
        let claude = HarnessKind::ClaudeCode;
        let no_auto = ["auto".to_string()];
        assert!(modes_for(claude, &no_auto).iter().all(|m| m.id != "auto"));
        assert_eq!(default_mode_for(claude, &[]), "auto");
        assert_eq!(default_mode_for(claude, &no_auto), "manual");
        assert_eq!(fit_mode(claude, "auto", &no_auto), "manual");
        assert_eq!(fit_mode(claude, "plan", &no_auto), "plan");
        assert_eq!(fit_mode(claude, "auto", &[]), "auto");
    }
}
