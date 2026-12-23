//! The session a `/btw` chat sees: a frozen, condensed copy of its
//! transcript, taken when the chat opens.

use serde_json::Value;

use crate::store::ChatItem;

/// About 24k tokens, at four characters a token.
pub const BUDGET_CHARS: usize = 96_000;
/// The longest single message kept, in characters.
const MAX_MESSAGE: usize = 6_000;
/// The longest tool detail (a path or command), in characters.
const MAX_DETAIL: usize = 160;

/// The transcript as plain lines, newest kept when it runs past
/// `budget_chars`: messages in full (up to a cap), each tool call one line,
/// thinking and tool output left out.
pub fn digest<'a>(items: impl IntoIterator<Item = &'a ChatItem>, budget_chars: usize) -> String {
    let lines: Vec<String> = items.into_iter().filter_map(line).collect();
    let mut kept = Vec::new();
    let mut used = 0;
    for line in lines.iter().rev() {
        let len = line.chars().count() + 1;
        if used + len > budget_chars {
            break;
        }
        used += len;
        kept.push(line.as_str());
    }
    let dropped = lines.len() - kept.len();
    kept.reverse();
    let mut out = String::new();
    if dropped > 0 {
        out.push_str(&format!("[{dropped} earlier entries left out]\n"));
    }
    out.push_str(&kept.join("\n"));
    out
}

fn line(item: &ChatItem) -> Option<String> {
    match item {
        ChatItem::User { text, .. } => Some(format!("User: {}", clip(text, MAX_MESSAGE))),
        ChatItem::ImplementationRequest { text } => {
            Some(format!("User (automatic): {}", clip(text, MAX_MESSAGE)))
        }
        ChatItem::Assistant { text, .. } if !text.trim().is_empty() => {
            Some(format!("Agent: {}", clip(text, MAX_MESSAGE)))
        }
        ChatItem::Tool {
            name,
            input,
            result,
            is_error,
            ..
        } => {
            let status = match (result, is_error) {
                (_, true) => "failed",
                (Some(_), false) => "done",
                (None, false) => "running",
            };
            let detail = tool_detail(input);
            Some(if detail.is_empty() {
                format!("Tool: {name} ({status})")
            } else {
                format!("Tool: {name} {} ({status})", clip(&detail, MAX_DETAIL))
            })
        }
        _ => None,
    }
}

/// What a tool call acted on: its path, command, pattern or URL.
fn tool_detail(input: &Value) -> String {
    ["file_path", "path", "command", "pattern", "url", "query"]
        .iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .map(|s| s.lines().next().unwrap_or_default().to_string())
        .unwrap_or_default()
}

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut}… [cut]")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn user(text: &str) -> ChatItem {
        ChatItem::User {
            text: text.into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        }
    }

    fn agent(text: &str) -> ChatItem {
        ChatItem::Assistant {
            text: text.into(),
            presentation: None,
        }
    }

    fn tool(name: &str, input: Value, result: Option<&str>, is_error: bool) -> ChatItem {
        ChatItem::Tool {
            id: "t".into(),
            name: name.into(),
            input,
            result: result.map(str::to_string),
            images: Vec::new(),
            is_error,
            nested: false,
            edit: None,
        }
    }

    #[test]
    fn keeps_messages_and_condenses_tools() {
        let items = vec![
            user("Add retries"),
            ChatItem::Thinking { text: "hmm".into() },
            agent("On it."),
            tool(
                "Edit",
                json!({"file_path": "src/server.rs", "old_string": "x"}),
                Some("a very long output"),
                false,
            ),
            tool("Bash", json!({"command": "cargo test\nmore"}), None, false),
            tool("Read", json!({"file_path": "nope"}), Some("err"), true),
        ];
        assert_eq!(
            digest(&items, BUDGET_CHARS),
            "User: Add retries\nAgent: On it.\nTool: Edit src/server.rs (done)\n\
             Tool: Bash cargo test (running)\nTool: Read nope (failed)"
        );
    }

    #[test]
    fn keeps_the_newest_within_the_budget() {
        let items = vec![user("first message"), agent("second"), user("third")];
        let out = digest(&items, 30);
        assert_eq!(
            out,
            "[1 earlier entries left out]\nAgent: second\nUser: third"
        );
    }

    #[test]
    fn clips_long_messages() {
        let long = "a".repeat(MAX_MESSAGE + 10);
        let out = digest(&[user(&long)], BUDGET_CHARS);
        assert!(out.ends_with("… [cut]"));
        assert!(out.chars().count() < MAX_MESSAGE + 30);
    }
}
