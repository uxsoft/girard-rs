//! The coding-agent CLIs Girard can drive, and whether they're installed.

use agent_core::Locked as _;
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
            Arc::new(girard_harness::GirardHarness),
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

/// The version of the Claude Code last asked, with the binary and its
/// modification time then, so an upgrade or another binary asks again.
struct CheckedVersion {
    binary: PathBuf,
    modified: Option<std::time::SystemTime>,
    version: Option<(u32, u32, u32)>,
}

fn checked_version() -> &'static std::sync::Mutex<Option<CheckedVersion>> {
    static CHECKED: std::sync::Mutex<Option<CheckedVersion>> = std::sync::Mutex::new(None);
    &CHECKED
}

/// The version of Claude Code at `binary`, asked with `--version` unless
/// known for this binary as it is now. Checks run one at a time, so one
/// waiting here gets the answer of the check under way, and a check of an
/// older binary can't overwrite a newer one's.
fn claude_version_of(binary: &std::path::Path) -> Option<(u32, u32, u32)> {
    let modified = std::fs::metadata(binary).and_then(|m| m.modified()).ok();
    let mut checked = checked_version().locked();
    if let Some(c) = checked.as_ref()
        && c.binary == binary
        && c.modified == modified
    {
        return c.version;
    }
    let version = std::process::Command::new(binary)
        .arg("--version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| parse_version(&String::from_utf8_lossy(&o.stdout)));
    *checked = Some(CheckedVersion {
        binary: binary.to_path_buf(),
        modified,
        version,
    });
    version
}

/// Asks Claude Code at `binary` for its version in the background, so it is
/// known by the time a session starts.
fn check_claude_version(binary: Option<PathBuf>) {
    if let Some(binary) = binary {
        std::thread::spawn(move || claude_version_of(&binary));
    }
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
    binary(HarnessKind::ClaudeCode)
        .and_then(|binary| claude_version_of(&binary))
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

/// Has [`binary`] say `kind` is installed, for tests that need a session to
/// be able to start without the CLI, which CI doesn't have. An installed one
/// stays.
#[cfg(test)]
pub fn pretend_installed(kind: HarnessKind) {
    binaries()
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(kind)
        .or_default()
        .get_or_insert_with(|| PathBuf::from("/nonexistent/girard-test-cli"));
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

/// The modes a plan can be approved in: `kind`'s modes but its plan mode,
/// most autonomous first, as the plan card's buttons.
pub fn approve_modes(kind: HarnessKind, unsupported: &[String]) -> Vec<ModeInfo> {
    let plan_mode = get(kind).plan_mode();
    modes_for(kind, unsupported)
        .into_iter()
        .rev()
        .filter(|m| Some(&m.id) != plan_mode.as_ref())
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
pub fn own_provider(kind: HarnessKind) -> Option<&'static str> {
    match kind {
        HarnessKind::ClaudeCode => Some(providers::CLAUDE_ID),
        HarnessKind::Codex => Some(providers::CHATGPT_ID),
        HarnessKind::CopilotCli => Some(providers::COPILOT_ID),
        HarnessKind::Girard => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Switching harness keeps a mode of the same kind, else falls back to
    /// the new harness's first mode, never a more permissive kind for one it
    /// lacks.
    #[test]
    fn switching_harness_keeps_the_kind_of_mode() {
        let to = |kind: HarnessKind, mode: &str| get(kind).normalize_mode(mode);
        use HarnessKind::*;
        assert_eq!(to(Girard, "acceptEdits"), "manual");
        assert_eq!(to(Girard, "autopilot"), "full-access");
        assert_eq!(to(Girard, "default"), "manual");
        assert_eq!(to(Girard, "read-only"), "manual");
        assert_eq!(to(Girard, "auto"), "auto");
        assert_eq!(to(CopilotCli, "full-access"), "autopilot");
        assert_eq!(to(CopilotCli, "auto"), "auto");
        assert_eq!(to(ClaudeCode, "default"), "manual");
        assert_eq!(to(ClaudeCode, "full-access"), "manual");
        assert_eq!(to(ClaudeCode, "plan"), "plan");
        assert_eq!(to(Codex, "default"), "auto");
    }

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

    #[cfg(unix)]
    #[test]
    fn a_changed_binary_is_asked_again() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let claude = tmp.path().join("claude");
        let write = |version: &str| {
            std::fs::write(
                &claude,
                format!("#!/bin/sh\necho '{version} (Claude Code)'\n"),
            )
            .unwrap();
            std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write("2.1.291");
        assert_eq!(claude_version_of(&claude), Some((2, 1, 291)));
        // An upgrade changes the binary's modification time.
        std::thread::sleep(std::time::Duration::from_millis(20));
        write("2.1.331");
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&claude)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(claude_version_of(&claude), Some((2, 1, 331)));
    }
}
