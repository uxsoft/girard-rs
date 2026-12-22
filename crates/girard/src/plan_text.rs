//! Plan protocol markers are retained on disk, but never used as display chrome.

/// Girard's plan markers as literals, for `concat!` in the instructions.
macro_rules! plan_open {
    () => {
        "<girard_plan>"
    };
}
macro_rules! plan_close {
    () => {
        "</girard_plan>"
    };
}
pub(crate) use {plan_close, plan_open};

/// Opening and closing markers in pairs.
const TAGS: [&str; 4] = [
    plan_open!(),
    plan_close!(),
    "<proposed_plan>",
    "</proposed_plan>",
];

/// Sent ahead of each message in plan mode to agents whose harness can't
/// propose a plan itself ([`agent_core::HarnessSpec::proposes_plans`]).
pub const PROPOSE_INSTRUCTIONS: &str = "You are in plan mode. When your plan is ready for the user's approval, end your reply with the complete plan inside <proposed_plan> and </proposed_plan> tags; Girard shows it as a plan card the user approves or rejects. Don't implement it until it is approved.";

/// Starts the message that implements a plan approved on a text plan card.
pub const IMPLEMENT_PLAN_PREFIX: &str = "The user approved your plan. Implement it now:\n";

const TEXT_PLAN_ID: &str = "text-plan-";

/// The request id of a plan card captured from a reply, which no harness
/// request stands behind.
pub fn text_plan_id() -> String {
    format!("{TEXT_PLAN_ID}{}", uuid::Uuid::new_v4().simple())
}

pub fn is_text_plan(request_id: &str) -> bool {
    request_id.starts_with(TEXT_PLAN_ID)
}

pub struct PlanText {
    pub display: String,
    pub plan: Option<String>,
    /// `display` without the block `plan` came from, for a reply whose plan
    /// a plan card shows instead.
    pub without_plan: String,
    pub incomplete: bool,
    pub wrapped: bool,
}

/// Recognize structural markers outside fenced, indented, and inline code.
/// An opening marker starts at the beginning of a line (or inside a wrapper).
/// Streaming callers may withhold a trailing partial marker until it resolves.
pub fn parse(text: &str, streaming: bool) -> PlanText {
    let mut display = String::with_capacity(text.len());
    let mut stack = Vec::new();
    let mut plan = None;
    let mut span = None;
    let mut start = 0;
    let mut fence: Option<(u8, usize)> = None;
    let mut inline = 0;
    let mut wrapped = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start_matches(' ');
        let indent = line.len() - trimmed.len();
        let marker = trimmed.as_bytes().first().copied().unwrap_or_default();
        let run = trimmed.bytes().take_while(|c| *c == marker).count();
        if let Some((kind, length)) = fence {
            if indent <= 3 && marker == kind && run >= length && trimmed[run..].trim().is_empty() {
                fence = None;
            }
            display.push_str(line);
            continue;
        }
        if indent >= 4 || line.starts_with('\t') {
            display.push_str(line);
            continue;
        }
        if inline == 0 && matches!(marker, b'`' | b'~') && run >= 3 {
            fence = Some((marker, run));
            display.push_str(line);
            continue;
        }
        let line_start = display.len();
        let mut stripped = false;
        let mut offset = 0;
        while offset < line.len() {
            let tail = &line[offset..];
            if tail.starts_with('`') {
                let count = tail.bytes().take_while(|c| *c == b'`').count();
                if inline == 0 {
                    inline = count;
                } else if inline == count {
                    inline = 0;
                }
                display.push_str(&tail[..count]);
                offset += count;
                continue;
            }
            let structural = inline == 0 && (!stack.is_empty() || line[..offset].trim().is_empty());
            if structural {
                if let Some(tag) = TAGS.iter().position(|tag| tail.starts_with(tag)) {
                    wrapped = true;
                    stripped = true;
                    let kind = tag / 2;
                    if tag % 2 == 0 {
                        if stack.is_empty() {
                            start = display.len();
                            plan = None;
                            span = None;
                        }
                        stack.push(kind);
                    } else if stack.last() == Some(&kind) {
                        stack.pop();
                        if stack.is_empty() {
                            let body = display[start..].trim();
                            plan = (!body.is_empty()).then(|| body.to_string());
                            span = Some((start, display.len()));
                        }
                    } else {
                        // Mismatched wrappers cannot authorize implementation.
                        plan = None;
                        span = None;
                        stack.push(usize::MAX);
                    }
                    offset += TAGS[tag].len();
                    continue;
                }
                if streaming && !tail.is_empty() && TAGS.iter().any(|tag| tag.starts_with(tail)) {
                    plan = None;
                    span = None;
                    break;
                }
            }
            let Some(ch) = tail.chars().next() else {
                break;
            };
            display.push(ch);
            offset += ch.len_utf8();
        }
        if stripped && display[line_start..].trim().is_empty() {
            display.truncate(line_start);
            start = start.min(display.len());
            span = span.map(|(from, to)| (from.min(line_start), to.min(line_start)));
        }
    }
    if !stack.is_empty() {
        plan = None;
    }
    let without_plan = match span.filter(|_| plan.is_some()) {
        Some((from, to)) => {
            let before = display[..from].trim_end();
            let after = display[to..].trim_start();
            let sep = if before.is_empty() || after.is_empty() {
                ""
            } else {
                "\n\n"
            };
            format!("{before}{sep}{after}")
        }
        None => display.trim_matches('\n').to_string(),
    };
    PlanText {
        display: display.trim_matches('\n').to_string(),
        plan,
        without_plan,
        incomplete: !stack.is_empty(),
        wrapped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrappers_preserve_prose_and_markdown() {
        let text = "Intro\n<proposed_plan>\n<girard_plan>\n# Plan\n\n- Work\n</girard_plan>\n</proposed_plan>\nAfter";
        let parsed = parse(text, false);
        assert_eq!(parsed.plan.as_deref(), Some("# Plan\n\n- Work"));
        assert!(parsed.display.starts_with("Intro\n"));
        assert!(parsed.display.ends_with("\nAfter"));
        assert!(!parsed.display.contains("<girard_plan>"));
        assert_eq!(parsed.without_plan, "Intro\n\nAfter");
        assert_eq!(
            parse("<girard_plan>Do it</girard_plan>", false)
                .plan
                .as_deref(),
            Some("Do it")
        );
    }

    #[test]
    fn without_plan_leaves_out_only_the_plan() {
        assert_eq!(
            parse(
                "Here's the plan.\n\n<girard_plan>\n# Plan\nDo it\n</girard_plan>\n",
                false
            )
            .without_plan,
            "Here's the plan."
        );
        assert_eq!(
            parse(
                "<girard_plan>\n# Plan\n</girard_plan>\n\nShall I go ahead?",
                false
            )
            .without_plan,
            "Shall I go ahead?"
        );
        assert_eq!(
            parse(
                "<proposed_plan>\n<girard_plan>Do it</girard_plan>\n</proposed_plan>",
                false
            )
            .without_plan,
            ""
        );
        for text in [
            "Intro\n<girard_plan>unfinished",
            "```xml\n<girard_plan>example</girard_plan>\n```",
            "<girard_plan> </girard_plan>",
        ] {
            let parsed = parse(text, false);
            assert_eq!(parsed.without_plan, parsed.display, "{text}");
        }
    }

    #[test]
    fn examples_are_not_plans() {
        for text in [
            "```xml\n<girard_plan>example</girard_plan>\n```",
            "~~~\n<proposed_plan>example</proposed_plan>\n~~~",
            "    <girard_plan>example</girard_plan>",
            "`<girard_plan>example</girard_plan>`",
            "Use <girard_plan>example</girard_plan> in the protocol.",
        ] {
            let parsed = parse(text, false);
            assert!(parsed.plan.is_none(), "{text}");
            assert_eq!(parsed.display, text);
        }
    }

    #[test]
    fn incomplete_and_streamed_wrappers() {
        let text = "<proposed_plan>\n<girard_plan>Do it</girard_plan>\n</proposed_plan>";
        for end in 1..text.len() {
            let parsed = parse(&text[..end], true);
            assert!(parsed.plan.is_none(), "{}", &text[..end]);
            assert!(!parsed.display.contains('<'), "{}", parsed.display);
        }
        assert!(parse(text, false).plan.is_some());
        for text in [
            "<girard_plan> </girard_plan>",
            "<girard_plan>unfinished",
            "<girard_plan>bad</proposed_plan>",
        ] {
            assert!(parse(text, false).plan.is_none());
        }
        assert!(
            parse("<girard_plan>old</girard_plan>\n<girard_plan>new", false)
                .plan
                .is_none()
        );
    }
}
