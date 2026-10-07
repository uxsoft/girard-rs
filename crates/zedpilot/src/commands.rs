//! Slash commands for the composer: Claude Code's own list, plus the few that
//! Zedpilot runs itself so its mode and model pickers stay in sync.

use claude_harness::SlashCommand;
use copilot_auth::Model;

use crate::connection::family_best;

/// `(name, description, argument hint)` of the commands Zedpilot handles.
/// They take precedence over Claude Code's commands of the same name.
const LOCAL: [(&str, &str, &str); 2] = [
    ("model", "Set the AI model for this session", "[model]"),
    (
        "plan",
        "Switch to Plan mode, optionally starting with a task",
        "[task]",
    ),
];

pub fn is_local(name: &str) -> bool {
    LOCAL.iter().any(|(n, ..)| *n == name)
}

/// Zedpilot's and Claude Code's commands, sorted by name.
pub fn merged(claude: &[SlashCommand]) -> Vec<SlashCommand> {
    let mut all: Vec<SlashCommand> = LOCAL
        .iter()
        .map(|(name, description, hint)| SlashCommand {
            name: name.to_string(),
            description: description.to_string(),
            argument_hint: hint.to_string(),
        })
        .chain(
            claude
                .iter()
                .filter(|c| !c.name.starts_with("__") && !is_local(&c.name))
                .cloned(),
        )
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// Commands whose name starts with `query`, then those merely containing it.
pub fn matching<'a>(commands: &'a [SlashCommand], query: &str) -> Vec<&'a SlashCommand> {
    let query = query.to_lowercase();
    let (mut hits, rest): (Vec<_>, Vec<_>) = commands
        .iter()
        .filter(|c| c.name.to_lowercase().contains(&query))
        .partition(|c| c.name.to_lowercase().starts_with(&query));
    hits.extend(rest);
    hits
}

/// Splits `/name args` into the command name and its (trimmed) arguments.
pub fn parse(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = rest
        .split_once(char::is_whitespace)
        .unwrap_or((rest, ""));
    (!name.is_empty()).then_some((name, args.trim()))
}

/// What the composer is in the middle of typing.
#[derive(Debug, PartialEq, Eq)]
pub enum Query<'a> {
    /// A command name: `/co`.
    Command(&'a str),
    /// The argument of a command: `/model son`.
    Argument { command: &'a str, arg: &'a str },
}

pub fn query(text: &str) -> Option<Query<'_>> {
    let rest = text.strip_prefix('/')?;
    if text.contains('\n') {
        return None;
    }
    match rest.split_once(char::is_whitespace) {
        None => Some(Query::Command(rest)),
        Some((command, arg)) => Some(Query::Argument {
            command,
            arg: arg.trim_start(),
        }),
    }
}

/// Models whose id or name contains `arg`.
pub fn matching_models<'a>(models: &'a [Model], arg: &str) -> Vec<&'a Model> {
    let arg = arg.to_lowercase();
    models
        .iter()
        .filter(|m| {
            m.id.to_lowercase().contains(&arg) || m.display_name().to_lowercase().contains(&arg)
        })
        .collect()
}

/// Resolves a `/model` argument: an exact id, a family alias (`sonnet`,
/// `opus`, `haiku`) or a unique-enough part of an id or name.
pub fn resolve_model<'a>(models: &'a [Model], arg: &str) -> Option<&'a Model> {
    let arg = arg.trim();
    models
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(arg))
        .or_else(|| {
            ["sonnet", "opus", "haiku"]
                .contains(&arg.to_lowercase().as_str())
                .then(|| family_best(models, &arg.to_lowercase()))
                .flatten()
        })
        .or_else(|| matching_models(models, arg).into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(name: &str) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: String::new(),
            argument_hint: String::new(),
        }
    }

    #[test]
    fn merges_local_over_claude() {
        let all = merged(&[cmd("model"), cmd("compact"), cmd("__internal")]);
        let names: Vec<_> = all.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["compact", "model", "plan"]);
        assert_eq!(all[1].argument_hint, "[model]");
    }

    #[test]
    fn matches_prefix_first() {
        let all = [cmd("code-review"), cmd("compact"), cmd("recompile")];
        let names: Vec<_> = matching(&all, "comp").iter().map(|c| &c.name).collect();
        assert_eq!(names, ["compact", "recompile"]);
        assert_eq!(matching(&all, "").len(), 3);
    }

    #[test]
    fn parses_commands() {
        assert_eq!(parse("/compact"), Some(("compact", "")));
        assert_eq!(parse(" /plan  fix the bug \n"), Some(("plan", "fix the bug")));
        assert_eq!(parse("hello /plan"), None);
        assert_eq!(parse("/"), None);
    }

    #[test]
    fn queries() {
        assert_eq!(query("/co"), Some(Query::Command("co")));
        assert_eq!(query("/"), Some(Query::Command("")));
        assert_eq!(
            query("/model  son"),
            Some(Query::Argument {
                command: "model",
                arg: "son"
            })
        );
        assert_eq!(query("/plan a\nb"), None);
        assert_eq!(query("hi"), None);
    }
}
