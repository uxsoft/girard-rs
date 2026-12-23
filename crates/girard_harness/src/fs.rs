//! The guided profile's file tools, named and shaped like Claude Code's:
//! Read, Edit and Write work on files directly; Grep and Glob run ripgrep.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use model_gateway::ir;
use serde_json::{Value, json};

use crate::{
    AUTO, FULL_ACCESS, PLAN,
    agent::Ctx,
    process::CancelToken,
    tools::{self, ToolOutput},
};

pub const READ: &str = "Read";
pub const EDIT: &str = "Edit";
pub const WRITE: &str = "Write";
pub const GREP: &str = "Grep";
pub const GLOB: &str = "Glob";

pub fn handles(name: &str) -> bool {
    matches!(name, READ | EDIT | WRITE | GREP | GLOB)
}

fn function(name: &str, description: &str, schema: Value) -> ir::Tool {
    ir::Tool {
        name: name.into(),
        description: description.into(),
        schema,
        kind: ir::ToolKind::Function,
    }
}

pub fn specs() -> Vec<ir::Tool> {
    vec![
        function(
            READ,
            "Read a text file, with line numbers (up to 2000 lines from `offset`, 1-based), or look at a picture.",
            json!({"type": "object", "properties": {
                "file_path": {"type": "string"},
                "offset": {"type": "integer"},
                "limit": {"type": "integer"}
            }, "required": ["file_path"]}),
        ),
        function(
            EDIT,
            "Replace `old_string` with `new_string` in a file. `old_string` must occur exactly once unless `replace_all`.",
            json!({"type": "object", "properties": {
                "file_path": {"type": "string"},
                "old_string": {"type": "string"},
                "new_string": {"type": "string"},
                "replace_all": {"type": "boolean"}
            }, "required": ["file_path", "old_string", "new_string"]}),
        ),
        function(
            WRITE,
            "Create a file, or replace its whole content.",
            json!({"type": "object", "properties": {
                "file_path": {"type": "string"},
                "content": {"type": "string"}
            }, "required": ["file_path", "content"]}),
        ),
        function(
            GREP,
            "Search file contents with a regular expression (ripgrep). Returns matching lines with their file and line number.",
            json!({"type": "object", "properties": {
                "pattern": {"type": "string"},
                "path": {"type": "string"},
                "glob": {"type": "string", "description": "Only files matching this glob, e.g. *.rs"}
            }, "required": ["pattern"]}),
        ),
        function(
            GLOB,
            "List files whose path matches a glob, e.g. src/**/*.ts.",
            json!({"type": "object", "properties": {
                "pattern": {"type": "string"},
                "path": {"type": "string"}
            }, "required": ["pattern"]}),
        ),
    ]
}

fn resolve(ctx: &Ctx, path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        ctx.env.cwd.join(path)
    }
}

/// Whether auto mode changes `path` without asking, as Claude Code's does:
/// inside the working directory, in a git repository that can undo it, and
/// not a file that configures or runs code on its own (hooks, editor tasks,
/// agent settings, environment loaders). Everything else goes to auto mode's
/// reviewer.
fn edits_workspace(ctx: &Ctx, path: &Path) -> bool {
    edits_workspace_in(&ctx.env.cwd, path)
}

/// Folders whose files configure or run code: git's own, hooks, editor
/// tasks, agent and MCP settings, CI and dev containers.
const PROTECTED_DIRS: &[&str] = &[
    ".git",
    ".githooks",
    ".husky",
    ".vscode",
    ".idea",
    ".claude",
    ".cargo",
    ".github",
    ".devcontainer",
];

/// Files that configure or run code wherever they are.
const PROTECTED_FILES: &[&str] = &[
    ".envrc",
    ".mcp.json",
    ".npmrc",
    ".yarnrc",
    ".yarnrc.yml",
    ".pre-commit-config.yaml",
    "mise.toml",
    ".mise.toml",
    ".tool-versions",
    ".gitmodules",
    ".gitattributes",
    ".gitconfig",
];

fn edits_workspace_in(cwd: &Path, path: &Path) -> bool {
    let dirs = agent_core::read_only::canonical_dirs(&[cwd.to_path_buf()]);
    let root = &dirs[0];
    if !root.ancestors().any(|dir| dir.join(".git").exists())
        || !agent_core::read_only::path_within(&path.to_string_lossy(), &dirs)
    {
        return false;
    }
    // The path as written, and through its folder's real location, so
    // neither `src/../.vscode` nor a link into `.git` slips past.
    let real = path
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .zip(path.file_name())
        .map(|(parent, name)| parent.join(name));
    std::iter::once(path.to_path_buf()).chain(real).all(|path| {
        let inside = path
            .strip_prefix(root)
            .or_else(|_| path.strip_prefix(cwd))
            .unwrap_or(&path);
        let names: Vec<_> = inside
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect();
        let file = names.last().copied().unwrap_or_default();
        !names.iter().any(|name| PROTECTED_DIRS.contains(name)) && !PROTECTED_FILES.contains(&file)
    })
}

const READ_LINES: usize = 2000;

pub async fn call(
    ctx: &Arc<Ctx>,
    call: &ir::ToolCall,
    args: &Value,
    mode: &str,
    token: &CancelToken,
) -> ToolOutput {
    let path = || args["file_path"].as_str().map(|p| resolve(ctx, p));
    match call.name.as_str() {
        READ => match path() {
            Some(path) => read(&path, args),
            None => ToolOutput::error("`file_path` is missing."),
        },
        EDIT | WRITE => {
            let Some(path) = path() else {
                return ToolOutput::error("`file_path` is missing.");
            };
            if mode == PLAN {
                return ToolOutput::error(
                    "Plan mode doesn't change files. Propose your plan with ExitPlanMode.",
                );
            }
            if mode != FULL_ACCESS
                && !ctx.env.allowed(&call.name)
                && !(mode == AUTO && edits_workspace(ctx, &path))
            {
                let mut input = args.clone();
                input["file_path"] = json!(path);
                if let Err(refused) =
                    tools::ask_permission(&ctx.env, &call.name, &call.id, input, None, token).await
                {
                    return refused;
                }
            }
            if call.name == WRITE {
                write(&path, args)
            } else {
                edit(&path, args)
            }
        }
        GREP => {
            let Some(pattern) = args["pattern"].as_str() else {
                return ToolOutput::error("`pattern` is missing.");
            };
            let mut command = format!(
                "rg --line-number --no-heading --color never -e {}",
                quote(pattern)
            );
            if let Some(glob) = args["glob"].as_str() {
                command.push_str(&format!(" -g {}", quote(glob)));
            }
            if let Some(path) = args["path"].as_str() {
                command.push_str(&format!(" {}", quote(path)));
            }
            command.push_str(" | head -n 500");
            shell(ctx, &command, token).await
        }
        GLOB => {
            let Some(pattern) = args["pattern"].as_str() else {
                return ToolOutput::error("`pattern` is missing.");
            };
            let mut command = format!("rg --files --color never -g {}", quote(pattern));
            if let Some(path) = args["path"].as_str() {
                command.push_str(&format!(" {}", quote(path)));
            }
            command.push_str(" | head -n 500");
            shell(ctx, &command, token).await
        }
        name => ToolOutput::error(format!("There is no tool named {name}.")),
    }
}

fn quote(s: &str) -> String {
    shlex::try_quote(s).map_or_else(|_| "''".into(), |q| q.into_owned())
}

async fn shell(ctx: &Ctx, command: &str, token: &CancelToken) -> ToolOutput {
    match tools::run_command(&ctx.env, command, Duration::from_secs(60), token, false).await {
        Ok(ran) if ran.output.trim().is_empty() => ToolOutput::ok("No matches."),
        Ok(ran) => ToolOutput::ok(tools::fit_output(
            ran.output.trim_end(),
            ctx.env.settings.max_output_chars,
            None,
        )),
        Err(e) => ToolOutput::error(format!("The search could not run: {e}")),
    }
}

fn image_type(path: &std::path::Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn read(path: &std::path::Path, args: &Value) -> ToolOutput {
    if let Some(media_type) = image_type(path) {
        let image = agent_core::Attachment::Image {
            path: path.to_path_buf(),
            media_type: media_type.into(),
        };
        return match image.read_image() {
            Ok(data) => ToolOutput {
                text: format!("The picture {}:", path.display()),
                images: vec![data],
                ..Default::default()
            },
            Err(e) => ToolOutput::error(format!("{e:#}")),
        };
    }
    let text = match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) => return ToolOutput::error(format!("{} can't be read: {e}", path.display())),
    };
    let offset = args["offset"].as_u64().unwrap_or(1).max(1) as usize;
    let limit = args["limit"].as_u64().map_or(READ_LINES, |l| l as usize);
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .skip(offset - 1)
        .take(limit)
        .map(|(i, line)| {
            let line: String = line.chars().take(2000).collect();
            format!("{:>6}\t{line}", i + 1)
        })
        .collect();
    if lines.is_empty() {
        return ToolOutput::ok("(empty)");
    }
    let total = text.lines().count();
    let mut out = lines.join("\n");
    if offset - 1 + lines.len() < total {
        out.push_str(&format!("\n… {total} lines in all; read on with `offset`."));
    }
    ToolOutput::ok(out)
}

/// Largest file a write is compared with, in bytes.
const MAX_COMPARED: u64 = 2 * 1024 * 1024;

fn write(path: &std::path::Path, args: &Value) -> ToolOutput {
    let Some(content) = args["content"].as_str() else {
        return ToolOutput::error("`content` is missing.");
    };
    // Read while it is still there; Girard shows what the write changed.
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_COMPARED);
    let old = small.then(|| std::fs::read_to_string(path).ok()).flatten();
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, content));
    match written {
        Ok(()) => ToolOutput {
            patch: old.map(|old| agent_core::patch::between(&old, content)),
            ..ToolOutput::ok(format!("Wrote {}.", path.display()))
        },
        Err(e) => ToolOutput::error(format!("{} can't be written: {e}", path.display())),
    }
}

fn edit(path: &std::path::Path, args: &Value) -> ToolOutput {
    let (Some(old), Some(new)) = (args["old_string"].as_str(), args["new_string"].as_str()) else {
        return ToolOutput::error("`old_string` and `new_string` are needed.");
    };
    if old.is_empty() {
        return ToolOutput::error(
            "`old_string` is empty: name the text to replace, or use Write for a whole file.",
        );
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => return ToolOutput::error(format!("{} can't be read: {e}", path.display())),
    };
    let count = text.matches(old).count();
    let all = args["replace_all"].as_bool() == Some(true);
    let replaced = match count {
        0 => return ToolOutput::error("`old_string` isn't in the file."),
        1 => text.replacen(old, new, 1),
        n if all => {
            let _ = n;
            text.replace(old, new)
        }
        n => {
            return ToolOutput::error(format!(
                "`old_string` occurs {n} times; make it unique or set replace_all."
            ));
        }
    };
    match std::fs::write(path, replaced) {
        Ok(()) => ToolOutput::ok(format!("Edited {}.", path.display())),
        Err(e) => ToolOutput::error(format!("{} can't be written: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Auto mode edits only what git can undo and nothing that runs code
    /// on its own.
    #[test]
    fn auto_edits_only_plain_files_in_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        // Not a repository yet: nothing can undo the edit.
        assert!(!edits_workspace_in(&cwd, &cwd.join("src/main.rs")));
        std::fs::create_dir(cwd.join(".git")).unwrap();
        assert!(edits_workspace_in(&cwd, &cwd.join("src/main.rs")));
        assert!(edits_workspace_in(&cwd, &cwd.join("new/file.txt")));
        for protected in [
            ".git/hooks/pre-commit",
            ".vscode/tasks.json",
            ".claude/settings.json",
            ".husky/pre-push",
            ".cargo/config.toml",
            ".envrc",
            ".mcp.json",
            "src/../.vscode/tasks.json",
            "web/.npmrc",
        ] {
            assert!(
                !edits_workspace_in(&cwd, &cwd.join(protected)),
                "{protected}"
            );
        }
        assert!(!edits_workspace_in(&cwd, &dir.path().join("elsewhere.txt")));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(cwd.join(".git"), cwd.join("src/g")).unwrap();
            assert!(!edits_workspace_in(&cwd, &cwd.join("src/g/config")));
        }
    }

    #[test]
    fn reads_with_line_numbers_and_edits_uniquely() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "one\ntwo\ntwo\n").unwrap();
        let out = read(&file, &json!({"offset": 2, "limit": 1}));
        assert_eq!(
            out.text,
            "     2\ttwo\n… 3 lines in all; read on with `offset`."
        );
        let out = edit(&file, &json!({"old_string": "two", "new_string": "2"}));
        assert!(out.is_error);
        let out = edit(
            &file,
            &json!({"old_string": "", "new_string": "x", "replace_all": true}),
        );
        assert!(out.is_error);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\ntwo\ntwo\n");
        let out = edit(&file, &json!({"old_string": "one", "new_string": "1"}));
        assert!(!out.is_error, "{}", out.text);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "1\ntwo\ntwo\n");
    }

    #[test]
    fn a_write_over_a_file_tells_what_it_changed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("new/a.txt");
        let first = write(&file, &json!({"content": "one\ntwo\n"}));
        assert_eq!(first.patch, None, "a new file");
        let again = write(&file, &json!({"content": "one\nTWO\n"}));
        assert_eq!(
            again.patch.as_deref(),
            Some("@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n")
        );
        let same = write(&file, &json!({"content": "one\nTWO\n"}));
        assert_eq!(same.patch.as_deref(), Some(""));
    }
}
