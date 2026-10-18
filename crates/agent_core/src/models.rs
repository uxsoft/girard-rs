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

/// The newest model of `family` in `models`: ids sort by version.
pub fn newest_of(models: &[ModelInfo], family: ClaudeFamily) -> Option<&ModelInfo> {
    models
        .iter()
        .filter(|m| claude_family(&m.id) == Some(family))
        .max_by(|a, b| a.id.cmp(&b.id))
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
    fn picks_the_newest_of_a_family() {
        let models: Vec<ModelInfo> = ["claude-opus-4.1", "claude-opus-4.5", "opusplan", "gpt-5"]
            .into_iter()
            .map(|id| ModelInfo::new(id, id))
            .collect();
        assert_eq!(newest_of(&models, Opus).unwrap().id, "claude-opus-4.5");
        assert!(newest_of(&models, Haiku).is_none());
    }
}
