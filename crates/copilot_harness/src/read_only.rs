//! Tool calls that only read inside the folders Girard lets the agent read
//! (its skills), which Girard allows without asking. Copilot CLI ignores
//! `--add-dir` over ACP, and in Agent mode asks before every shell command.

use std::path::PathBuf;

use agent_core::read_only::{path_within, reads_within};
use serde_json::Value;

/// Whether ACP tool call `call` only reads inside `dirs`, which are
/// canonical.
pub(super) fn auto_allowed(call: &Value, dirs: &[PathBuf]) -> bool {
    if dirs.is_empty() {
        return false;
    }
    match call["kind"].as_str() {
        Some("read") => {
            let paths: Vec<&str> = call["locations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["path"].as_str())
                .chain(call["rawInput"]["path"].as_str())
                .collect();
            !paths.is_empty() && paths.iter().all(|p| path_within(p, dirs))
        }
        Some("execute") => call["rawInput"]["command"]
            .as_str()
            .is_some_and(|c| reads_within(c, dirs)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn allows_file_reads_inside_only() {
        let root = std::env::temp_dir()
            .join(format!("copilot-read-only-{}", std::process::id()))
            .join("skills");
        std::fs::create_dir_all(root.join("mylearnings")).unwrap();
        std::fs::write(root.join("mylearnings/SKILL.md"), "x").unwrap();
        let dirs = agent_core::read_only::canonical_dirs(std::slice::from_ref(&root));
        let skill = dirs[0].join("mylearnings/SKILL.md").display().to_string();
        let read = |path: &str| json!({"kind": "read", "rawInput": {"path": path}, "locations": [{"path": path}]});
        assert!(auto_allowed(&read(&skill), &dirs));
        assert!(!auto_allowed(&read("/etc/passwd"), &dirs));
        assert!(!auto_allowed(&read("SKILL.md"), &dirs));
        assert!(!auto_allowed(&read(&skill), &[]));
        let run = |command: String| json!({"kind": "execute", "rawInput": {"command": command}});
        assert!(auto_allowed(&run(format!("cat {skill}")), &dirs));
        assert!(!auto_allowed(&run("git status".into()), &dirs));
        assert!(!auto_allowed(
            &json!({"kind": "edit", "rawInput": {"path": skill}}),
            &dirs
        ));
        std::fs::remove_dir_all(root.parent().unwrap()).ok();
    }
}
