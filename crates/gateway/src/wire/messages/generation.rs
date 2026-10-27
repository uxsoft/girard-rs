//! What a Claude model takes, by generation, where a translation has to
//! choose for a client that doesn't know: OpenAI clients send neither
//! `max_tokens` nor thinking settings Anthropic would accept.

use agent_core::models::claude_version;
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Generation {
    version: Option<(u32, u32)>,
}

impl Generation {
    pub(super) fn of(model: &str) -> Self {
        Self {
            version: claude_version(model),
        }
    }

    /// Before Claude 3.7 there was no extended thinking.
    pub(super) fn before_extended_thinking(self) -> bool {
        self.version.is_some_and(|v| v < (3, 7))
    }

    /// From Claude 4.6 on, thinking is adaptive and steered by
    /// `output_config.effort`; a thinking budget and sampling parameters are
    /// rejected, and so is forced tool use. An id with no version is taken
    /// to be current.
    pub(super) fn adaptive(self) -> bool {
        self.version.is_none_or(|v| v >= (4, 6))
    }

    /// Anthropic requires `max_tokens`; OpenAI clients may leave it out, and
    /// the largest every model of the generation takes is the safe choice.
    pub(super) fn default_max_tokens(self) -> u64 {
        match self.version {
            Some(v) if v < (3, 5) => 4096,
            Some(v) if v < (3, 7) => 8192,
            _ => 32_000,
        }
    }

    /// Bedrock caches prompts from Claude 3.5 Haiku and 3.7 Sonnet on, and
    /// rejects `cache_control` on the models before.
    pub(super) fn caches(self, model: &str) -> bool {
        match self.version {
            Some(v) if v < (3, 5) => false,
            Some(v) if v < (3, 7) => model.contains("haiku"),
            _ => true,
        }
    }
}

/// The thinking budget for an OpenAI `reasoning_effort`, on the models that
/// take a budget rather than an effort.
pub(super) fn thinking_budget(effort: &str) -> Option<u64> {
    match effort {
        "low" => Some(4096),
        "medium" => Some(10_000),
        "high" => Some(16_000),
        "xhigh" | "max" => Some(24_000),
        _ => None,
    }
}

/// The `output_config.effort` for an OpenAI `reasoning_effort`, on the
/// adaptive models: thinking can't be turned off on all of them, so the
/// lowest effort stands in for none. `xhigh` arrived with Claude 4.7.
pub(super) fn adaptive_effort(effort: &str, generation: Generation) -> Option<&'static str> {
    match effort {
        "none" | "minimal" | "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" if generation.version.is_none_or(|v| v >= (4, 7)) => Some("xhigh"),
        "xhigh" => Some("high"),
        "max" => Some("max"),
        _ => None,
    }
}

/// Whether `messages` ends where a new turn starts — on what the user said,
/// not on tool results. A tool loop has to send the model's signed thinking
/// back, which Chat Completions clients can't carry, so without it a
/// thinking budget is only asked for at the start of a turn.
pub(super) fn starts_turn(messages: &[Value]) -> bool {
    messages.last().is_some_and(|last| {
        last["role"] == "user"
            && !last["content"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|b| b["type"] == "tool_result")
    })
}
