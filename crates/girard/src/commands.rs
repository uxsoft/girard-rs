//! Slash commands for the composer: the harness's own list, plus the few that
//! Girard runs itself so its mode and model pickers stay in sync.

use agent_core::SlashCommand;
use agent_core::models::{ClaudeFamily, claude_family};

use crate::provider_hub::ModelChoice;

/// `(name, description, argument hint)` of the commands Girard handles.
/// They take precedence over the harness's commands of the same name.
const LOCAL: [(&str, &str, &str); 4] = [
    (
        "btw",
        "Ask a side question; the agent won't see it",
        "<question>",
    ),
    ("model", "Set the AI model for this session", "[model]"),
    (
        "plan",
        "Switch to Plan mode, optionally starting with a task",
        "[task]",
    ),
    (
        "restart",
        "Restart the agent and reconnect its MCP servers",
        "",
    ),
];

pub fn is_local(name: &str) -> bool {
    LOCAL.iter().any(|(n, ..)| *n == name)
}

/// Girard's and the harness's commands, sorted by name.
pub fn merged(harness: &[SlashCommand]) -> Vec<SlashCommand> {
    let mut all: Vec<SlashCommand> = LOCAL
        .iter()
        .map(|(name, description, hint)| SlashCommand {
            name: name.to_string(),
            description: description.to_string(),
            argument_hint: hint.to_string(),
        })
        .chain(
            harness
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
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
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

/// Models whose id, name or provider contains `arg`.
pub fn matching_models<'a>(models: &'a [ModelChoice], arg: &str) -> Vec<&'a ModelChoice> {
    let arg = arg.to_lowercase();
    models
        .iter()
        .filter(|m| {
            m.model.id.to_lowercase().contains(&arg)
                || m.model.display_name().to_lowercase().contains(&arg)
                || m.provider_name.to_lowercase().contains(&arg)
        })
        .collect()
}

/// Resolves a `/model` argument: an exact id, a family alias (`sonnet`,
/// `opus`, `haiku`) or a unique-enough part of an id or name. Models of
/// `provider` win ties.
pub fn resolve_model<'a>(
    models: &'a [ModelChoice],
    provider: &str,
    arg: &str,
) -> Option<&'a ModelChoice> {
    let arg = arg.trim();
    let lower = arg.to_lowercase();
    let preferred = |hits: Vec<&'a ModelChoice>| {
        hits.iter()
            .find(|m| m.provider_id == provider)
            .or(hits.first())
            .copied()
    };
    let exact = models
        .iter()
        .filter(|m| m.model.id.eq_ignore_ascii_case(arg))
        .collect();
    preferred(exact)
        .or_else(|| {
            let family = ClaudeFamily::from_alias(&lower)?;
            // The newest of the family, per provider.
            let mut family: Vec<&ModelChoice> = models
                .iter()
                .filter(|m| claude_family(&m.model.id) == Some(family))
                .collect();
            family.sort_by(|a, b| b.model.id.cmp(&a.model.id));
            preferred(family)
        })
        .or_else(|| preferred(matching_models(models, arg)))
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
        assert_eq!(names, ["btw", "compact", "model", "plan", "restart"]);
        assert_eq!(all[2].argument_hint, "[model]");
        assert!(is_local("btw"));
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
        assert_eq!(
            parse(" /plan  fix the bug \n"),
            Some(("plan", "fix the bug"))
        );
        assert_eq!(parse("hello /plan"), None);
        assert_eq!(parse("/"), None);
    }

    #[test]
    fn resolves_models_preferring_the_provider() {
        let choice = |provider: &str, id: &str| ModelChoice {
            provider_id: provider.into(),
            provider_name: provider.into(),
            model: agent_core::ModelInfo::new(id, id),
        };
        let models = [
            choice("copilot", "claude-sonnet-4"),
            choice("copilot", "claude-sonnet-4.5"),
            choice("router", "claude-sonnet-4.5"),
            choice("router", "gpt-5"),
        ];
        let pick = |provider, arg| {
            resolve_model(&models, provider, arg)
                .map(|m| (m.provider_id.as_str(), m.model.id.as_str()))
        };
        assert_eq!(
            pick("router", "sonnet"),
            Some(("router", "claude-sonnet-4.5"))
        );
        assert_eq!(
            pick("copilot", "sonnet"),
            Some(("copilot", "claude-sonnet-4.5"))
        );
        assert_eq!(pick("copilot", "GPT-5"), Some(("router", "gpt-5")));
        assert_eq!(
            pick("copilot", "router"),
            Some(("router", "claude-sonnet-4.5"))
        );
        assert_eq!(pick("copilot", "nope"), None);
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
