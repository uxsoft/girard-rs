//! How full the context window is, and what fills it.

use agent_core::{ContextCategory, ContextKind, ContextUsage};
use model_gateway::ir;

/// The context window of `model`, as far as its name tells: the providers'
/// catalogs don't say.
pub fn window(model: &str) -> u64 {
    let m = model.to_ascii_lowercase();
    if m.contains("[1m]") || m.contains("gemini") {
        1_000_000
    } else if m.starts_with("gpt-5") || m.starts_with("gpt-6") || m.contains("codex") {
        272_000
    } else if m.contains("claude")
        || m.contains("opus")
        || m.contains("sonnet")
        || m.contains("haiku")
    {
        200_000
    } else {
        128_000
    }
}

/// Tokens in `text`, roughly.
pub fn estimate(text: &str) -> u64 {
    (text.len() as u64).div_ceil(4)
}

fn part_tokens(part: &ir::Part) -> (u64, u64) {
    match part {
        ir::Part::Text { text, .. } => (estimate(text), 0),
        ir::Part::Reasoning { text, .. } => (estimate(text), 0),
        ir::Part::Image(_) => (1_600, 0),
        ir::Part::ToolCall(call) => (
            match &call.kind {
                ir::CallKind::Function { arguments } => estimate(arguments),
                ir::CallKind::Custom { input } => estimate(input),
                ir::CallKind::LocalShell { command, .. } => estimate(&command.to_string()),
            },
            0,
        ),
        ir::Part::ToolResult { content, .. } => (0, content.iter().map(|p| part_tokens(p).0).sum()),
    }
}

/// A breakdown of the context: `used` is the latest request's prompt and
/// reply as the provider counted them, when known.
pub fn usage(
    model: &str,
    system: &str,
    tools: &[ir::Tool],
    messages: &[ir::Message],
    used: Option<u64>,
) -> ContextUsage {
    let limit = window(model);
    let system = estimate(system);
    let tools: u64 = tools
        .iter()
        .map(|t| estimate(&t.description) + estimate(&t.schema.to_string()) + 8)
        .sum();
    let (mut talk, mut results) = (0, 0);
    for part in messages.iter().flat_map(|m| &m.parts) {
        let (t, r) = part_tokens(part);
        talk += t;
        results += r;
    }
    let estimated = system + tools + talk + results;
    let used = used.filter(|u| *u > 0).unwrap_or(estimated);
    // Scale the estimates to what was counted.
    let scale = |n: u64| (n * used).checked_div(estimated).unwrap_or(0);
    let category = |name: &str, tokens: u64, kind| ContextCategory {
        name: name.into(),
        tokens,
        kind,
    };
    ContextUsage {
        used,
        limit: Some(limit),
        model: Some(model.to_string()),
        categories: vec![
            category("System prompt", scale(system), ContextKind::Used),
            category("Tools", scale(tools), ContextKind::Used),
            category("Messages", scale(talk), ContextKind::Used),
            category("Tool results", scale(results), ContextKind::Used),
            category("Free space", limit.saturating_sub(used), ContextKind::Free),
        ],
        sections: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_the_context_down() {
        let messages = vec![ir::Message::new(
            ir::Role::User,
            vec![ir::Part::text("x".repeat(400))],
        )];
        let u = usage("claude-opus-5-5", "sys", &[], &messages, None);
        assert_eq!(u.limit, Some(200_000));
        assert_eq!(u.categories[2].tokens, 100);
        assert_eq!(u.categories[4].kind, ContextKind::Free);
        let counted = usage("gpt-5", "sys", &[], &messages, Some(1_010));
        assert_eq!(counted.used, 1_010);
    }
}
