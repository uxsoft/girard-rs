//! The system prompt. The freehand one describes how the session works and
//! decides nothing for the model (Freehand, arXiv 2612.02442); the guided
//! one adds the workflow weaker models do better with. Project instructions
//! (AGENTS.md, CLAUDE.md) and MCP servers' instructions follow either.

use std::path::{Path, PathBuf};

use agent_core::WireApi;

use crate::{
    profile::{Profile, Settings},
    transcript,
};

/// What the prompt describes.
pub struct PromptContext<'a> {
    pub cwd: &'a Path,
    pub transcript: &'a Path,
    pub wire: WireApi,
    pub settings: &'a Settings,
    /// Whether the session is in plan mode.
    pub plan_mode: bool,
    /// Whether it may delegate to sub-agents.
    pub subagents: bool,
    /// Instructions from MCP servers, by server.
    pub mcp_instructions: &'a [(String, String)],
    pub project_instructions: &'a [(PathBuf, String)],
}

pub fn system_prompt(c: &PromptContext<'_>) -> String {
    let mut prompt = match c.settings.profile {
        Profile::Freehand => freehand(c),
        Profile::Guided => guided(c),
    };
    if c.plan_mode {
        prompt.push_str(
            "\n\nYou are in plan mode: commands can read anything but can't change the project. Explore, then propose your plan with ExitPlanMode; once the user approves it, you carry it out.",
        );
    }
    for (path, text) in c.project_instructions {
        prompt.push_str(&format!(
            "\n\n# Instructions from {}\n\n{}",
            path.display(),
            text.trim()
        ));
    }
    for (server, text) in c.mcp_instructions {
        prompt.push_str(&format!("\n\n# The {server} tools\n\n{}", text.trim()));
    }
    if !c.settings.prompt_suffix.trim().is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(c.settings.prompt_suffix.trim());
    }
    prompt
}

fn environment(c: &PromptContext<'_>) -> String {
    format!(
        "Your working directory is {}. The computer runs {}.",
        c.cwd.display(),
        std::env::consts::OS
    )
}

fn freehand(c: &PromptContext<'_>) -> String {
    let s = c.settings;
    let mut p = format!(
        "You are an agent in Girard, a desktop app where people work with coding agents. {}\n\n\
         You act through the `bash` tool: each call runs `bash -lc <command>` in the working directory and returns its combined output and exit code. You set each command's timeout (`timeout_s`, default {} seconds); `run_in_background` starts a long job and you are told when it ends. Replying without a tool call ends your turn and hands control back to the user.",
        environment(c),
        s.bash_timeout_s,
    );
    if s.self_managed_context {
        p.push_str(&format!(
            "\n\nYour context is yours to manage. The conversation so far is in {}, as a JSON array of {} messages. Between tool calls you may rewrite it: condense or drop old turns and bulky outputs, or insert an image part such as {} to look at a picture, and prune it later. The next request sends the edited file; an invalid edit is undone and you are told why.",
            c.transcript.display(),
            transcript::format_name(c.wire),
            transcript::image_part(c.wire),
        ));
    }
    if s.footer {
        p.push_str(
            " Each tool result ends with a meter: turn, context size, tokens used (cached), estimated cost and time elapsed.",
        );
    }
    p.push_str(
        "\n\nThe other tools connect you to Girard and the person you work with: ask them questions, keep a to-do list they can see",
    );
    if c.subagents {
        p.push_str(", hand work to a sub-agent");
    }
    p.push_str(
        ".\n\nNothing else is decided for you. How you approach the task, how you use your context, and so on are yours to manage.",
    );
    p
}

fn guided(c: &PromptContext<'_>) -> String {
    let s = c.settings;
    let mut p = format!(
        "You are a coding agent in Girard, a desktop app where people work with coding agents. {}\n\n\
         # Tools\n\
         - Read, Grep and Glob find and read files; prefer them to shell commands for that. Read large files in ranges.\n\
         - Edit changes a file by replacing an exact string; Write creates or replaces a whole file. Read a file before you edit it.\n\
         - `bash` runs `bash -lc <command>` in the working directory (default timeout {} seconds, `timeout_s` to change it; `run_in_background` for servers and long jobs).\n\
         - TodoWrite keeps a to-do list the user sees. AskUserQuestion asks the user when something is unclear and you can't decide it yourself.\n\n\
         # How to work\n\
         1. Understand the request and look at the relevant code before changing anything.\n\
         2. For work with several steps, write a to-do list and keep it up to date: one item in progress at a time.\n\
         3. Make focused changes that follow the code's existing style.\n\
         4. Verify: build, run the tests or the program, and fix what fails.\n\
         5. End with a short summary of what you changed and how you checked it.\n\n\
         Keep replies short. Replying without a tool call ends your turn.",
        environment(c),
        s.bash_timeout_s,
    );
    if s.footer {
        p.push_str(
            " Each tool result ends with a meter: turn, context size, tokens used (cached), estimated cost and time elapsed.",
        );
    }
    p
}

/// The instruction files that apply in `cwd`: AGENTS.md and CLAUDE.md from
/// the repository's root down to `cwd`, and the user's own in `user_dir`.
pub fn project_instructions(cwd: &Path, user_dir: Option<&Path>) -> Vec<(PathBuf, String)> {
    const NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
    let mut dirs: Vec<&Path> = Vec::new();
    for dir in cwd.ancestors() {
        dirs.push(dir);
        if dir.join(".git").exists() {
            break;
        }
    }
    // The root's first: deeper ones refine it.
    dirs.reverse();
    let mut files: Vec<PathBuf> = user_dir
        .into_iter()
        .flat_map(|d| NAMES.map(|n| d.join(n)))
        .collect();
    for dir in dirs {
        files.extend(NAMES.map(|n| dir.join(n)));
    }
    let mut seen = Vec::new();
    files
        .into_iter()
        .filter_map(|path| {
            let text = std::fs::read_to_string(&path).ok()?;
            // A CLAUDE.md that only points at AGENTS.md says nothing more.
            let trimmed = text.trim();
            if trimmed.is_empty() || seen.contains(&trimmed.to_string()) {
                return None;
            }
            seen.push(trimmed.to_string());
            Some((path, text))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Overrides;

    #[test]
    fn the_freehand_prompt_stays_short_and_descriptive() {
        let settings = Settings::new(Profile::Freehand, &Overrides::default());
        let c = PromptContext {
            cwd: Path::new("/work"),
            transcript: Path::new("/s/transcript.json"),
            wire: WireApi::Messages,
            settings: &settings,
            plan_mode: false,
            subagents: true,
            mcp_instructions: &[],
            project_instructions: &[],
        };
        let prompt = system_prompt(&c);
        let words = prompt.split_whitespace().count();
        assert!((150..320).contains(&words), "{words} words:\n{prompt}");
        assert!(prompt.contains("/s/transcript.json"));
        assert!(prompt.contains("Nothing else is decided for you."));
    }

    #[test]
    fn reads_instructions_from_the_repository_down() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("AGENTS.md"), "root rules").unwrap();
        std::fs::write(root.join("CLAUDE.md"), "root rules").unwrap();
        std::fs::write(root.join("app/AGENTS.md"), "app rules").unwrap();
        let found = project_instructions(&root.join("app"), None);
        let texts: Vec<&str> = found.iter().map(|(_, t)| t.as_str()).collect();
        assert_eq!(texts, ["root rules", "app rules"]);
    }
}
