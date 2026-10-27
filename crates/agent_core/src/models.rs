//! Telling Claude models apart by id. Providers list them under different
//! ids (`claude-sonnet-4-5-20250929`, `claude-sonnet-4.5`,
//! `anthropic/claude-sonnet-4.5`) and Claude Code adds aliases (`sonnet`,
//! `opus`, `haiku`, `opusplan`); this is the one place that reads them.

use crate::ModelInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeFamily {
    Opus,
    Sonnet,
    Haiku,
    /// A Claude model of no single family, such as the `opusplan` hybrid.
    Other,
}

impl ClaudeFamily {
    /// The family Claude Code's alias `alias` (`sonnet`, `opus`, `haiku`)
    /// names, ignoring case.
    pub fn from_alias(alias: &str) -> Option<Self> {
        match alias.to_ascii_lowercase().as_str() {
            "opus" => Some(Self::Opus),
            "sonnet" => Some(Self::Sonnet),
            "haiku" => Some(Self::Haiku),
            _ => None,
        }
    }
}

/// The Claude family of the model `id`, or `None` when it isn't a Claude
/// model.
pub fn claude_family(id: &str) -> Option<ClaudeFamily> {
    let id = id.to_ascii_lowercase();
    if id.contains("opusplan") {
        return Some(ClaudeFamily::Other);
    }
    [
        ("opus", ClaudeFamily::Opus),
        ("sonnet", ClaudeFamily::Sonnet),
        ("haiku", ClaudeFamily::Haiku),
    ]
    .into_iter()
    .find(|(name, _)| id.contains(name))
    .map(|(_, family)| family)
    .or_else(|| id.contains("claude").then_some(ClaudeFamily::Other))
}

/// The `(major, minor)` version of the Claude model `id`, wherever the id
/// puts it: `claude-opus-4-5-20251101`, `claude-3-7-sonnet`,
/// `us.anthropic.claude-sonnet-4-5-20250929-v1:0`, `claude-sonnet-4.5`.
/// `None` when the id has no version, such as an alias.
pub fn claude_version(id: &str) -> Option<(u32, u32)> {
    let id = id.to_ascii_lowercase();
    let rest = &id[id.find("claude")?..];
    let rest = rest.split(':').next().unwrap_or(rest);
    let mut numbers = rest
        .split(['-', '.'])
        // A `-v1` suffix is Bedrock's revision, not the model's version.
        .take_while(|part| !(part.starts_with('v') && part[1..].parse::<u32>().is_ok()))
        .filter(|part| part.len() <= 2)
        .filter_map(|part| part.parse::<u32>().ok());
    let major = numbers.next()?;
    Some((major, numbers.next().unwrap_or(0)))
}

/// Orders model ids oldest to newest: by [`claude_version`], then by id. Ids
/// alone sort wrong: `us.anthropic.claude-sonnet-4-5` after
/// `global.anthropic.claude-sonnet-5-5`, `4.10` before `4.5`.
pub fn cmp_newest(a: &str, b: &str) -> std::cmp::Ordering {
    (claude_version(a), a).cmp(&(claude_version(b), b))
}

/// The newest model of `family` in `models`, by [`cmp_newest`].
pub fn newest_of(models: &[ModelInfo], family: ClaudeFamily) -> Option<&ModelInfo> {
    models
        .iter()
        .filter(|m| claude_family(&m.id) == Some(family))
        .max_by(|a, b| cmp_newest(&a.id, &b.id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClaudeFamily::*;

    #[test]
    fn classifies_ids_aliases_and_vendor_prefixes() {
        for (id, family) in [
            ("claude-sonnet-4-5-20250929", Some(Sonnet)),
            ("claude-opus-4.1", Some(Opus)),
            ("anthropic/claude-haiku-4.5", Some(Haiku)),
            ("us.anthropic.claude-3-7-sonnet", Some(Sonnet)),
            ("sonnet", Some(Sonnet)),
            ("Opus", Some(Opus)),
            ("opusplan", Some(Other)),
            ("claude-instant", Some(Other)),
            ("gpt-5", None),
            ("gemini-2.5-pro", None),
        ] {
            assert_eq!(claude_family(id), family, "{id}");
        }
        assert_eq!(ClaudeFamily::from_alias("Haiku"), Some(Haiku));
        assert_eq!(ClaudeFamily::from_alias("claude"), None);
    }

    #[test]
    fn reads_versions_wherever_the_id_puts_them() {
        for (id, version) in [
            ("claude-opus-4-5-20251101", Some((4, 5))),
            ("claude-opus-4-20250514", Some((4, 0))),
            ("claude-3-7-sonnet-20250219", Some((3, 7))),
            ("us.anthropic.claude-sonnet-4-5-20250929-v1:0", Some((4, 5))),
            ("anthropic.claude-3-haiku-20240307-v1:0", Some((3, 0))),
            ("claude-sonnet-4.5", Some((4, 5))),
            ("claude-sonnet-4.10", Some((4, 10))),
            ("us.anthropic.claude-opus-5-5", Some((5, 5))),
            ("claude-fable-5", Some((5, 0))),
            ("sonnet", None),
            ("gpt-5", None),
        ] {
            assert_eq!(claude_version(id), version, "{id}");
        }
    }

    #[test]
    fn picks_the_newest_of_a_family() {
        let models: Vec<ModelInfo> = ["claude-opus-4.1", "claude-opus-4.5", "opusplan", "gpt-5"]
            .into_iter()
            .map(|id| ModelInfo::new(id, id))
            .collect();
        assert_eq!(newest_of(&models, Opus).unwrap().id, "claude-opus-4.5");
        assert!(newest_of(&models, Haiku).is_none());
    }

    #[test]
    fn newest_goes_by_version_not_id_order() {
        let newest = |ids: &[&str]| {
            let models: Vec<ModelInfo> = ids.iter().map(|id| ModelInfo::new(*id, *id)).collect();
            newest_of(&models, Sonnet).unwrap().id.clone()
        };
        assert_eq!(
            newest(&[
                "global.anthropic.claude-sonnet-5-5-v1:0",
                "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
            ]),
            "global.anthropic.claude-sonnet-5-5-v1:0"
        );
        assert_eq!(
            newest(&["claude-sonnet-4.10", "claude-sonnet-4.5"]),
            "claude-sonnet-4.10"
        );
    }
}
