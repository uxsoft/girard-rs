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
    BINARIES.get_or_init(|| {
        let found = scan();
        check_claude_version(found.get(&HarnessKind::ClaudeCode).cloned().flatten());
        RwLock::new(found)
    })
}

/// The first Claude Code release that reads skills over MCP.
const MCP_SKILLS_SINCE: (u32, u32, u32) = (2, 1, 331);

/// The installed Claude Code's version, once [`check_claude_version`] has
/// asked it; `None` until then or when it couldn't say.
fn claude_version() -> &'static RwLock<Option<(u32, u32, u32)>> {
    static VERSION: RwLock<Option<(u32, u32, u32)>> = RwLock::new(None);
    &VERSION
}

/// Asks Claude Code at `binary` for its version, in the background.
fn check_claude_version(binary: Option<PathBuf>) {
    *claude_version()
        .write()
        .unwrap_or_else(PoisonError::into_inner) = None;
    let Some(binary) = binary else { return };
    std::thread::spawn(move || {
        let version = std::process::Command::new(&binary)
            .arg("--version")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| parse_version(&String::from_utf8_lossy(&o.stdout)));
        *claude_version()
            .write()
            .unwrap_or_else(PoisonError::into_inner) = version;
    });
}

/// The `x.y.z` that `claude --version` starts with ("2.1.291 (Claude Code)").
fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split_whitespace().next()?.split(['.', '-']);
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// Whether the installed Claude Code reads skills over MCP, so its sessions
/// get Girard's skills from Girard's MCP server rather than in their context.
pub fn claude_reads_mcp_skills() -> bool {
    binaries();
    claude_version()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .is_some_and(|v| v >= MCP_SKILLS_SINCE)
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
    let found = scan();
    check_claude_version(found.get(&HarnessKind::ClaudeCode).cloned().flatten());
    *binaries().write().unwrap_or_else(PoisonError::into_inner) = found;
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

    #[test]
    fn claude_versions_parse() {
        assert_eq!(parse_version("2.1.291 (Claude Code)\n"), Some((2, 1, 291)));
        assert_eq!(parse_version("2.1.331"), Some((2, 1, 331)));
        assert_eq!(parse_version("Claude Code"), None);
        assert!(parse_version("2.1.331").unwrap() >= MCP_SKILLS_SINCE);
        assert!(parse_version("2.1.291").unwrap() < MCP_SKILLS_SINCE);
    }
}
