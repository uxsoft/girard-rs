//! The Code Review stage's protocol: the reviewer's prompt, its findings
//! block and the message that hands chosen findings to the ticket's agent.
use super::Ticket;
use crate::git::git_stdout;
use anyhow::Result;
use serde::Deserialize;

pub const REVIEW_INSTRUCTIONS: &str = "This is a Girard code review session. Another agent implemented a Kanban ticket; review its changes for correctness bugs and real problems: logic errors, unhandled cases, regressions, data loss, security issues, broken builds or tests, and departures from the ticket's intent. Ignore style and taste. Do not edit, create or delete files, and do not commit; read the code and run read-only commands only. You run in plan mode only to keep the worktree unchanged: do not propose a plan or call ExitPlanMode. Report each problem once, with the evidence for it. End your final response with the findings as a JSON array inside <girard_review> and </girard_review> tags, each finding an object with \"severity\" (\"high\", \"medium\" or \"low\"), \"file\", \"line\" (optional), \"title\" (one sentence) and \"details\" (why it is wrong and how it fails). Use <girard_review>[]</girard_review> when you find nothing worth fixing.";

/// The diff embedded in the prompt is capped; the reviewer runs the command
/// itself for the rest.
const DIFF_LIMIT: usize = 120_000;

/// One problem the reviewer reported.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Finding {
    #[serde(default)]
    pub severity: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub line: Option<serde_json::Value>,
    pub title: String,
    #[serde(default)]
    pub details: Option<String>,
}

impl Finding {
    /// The editable text of the finding in the ticket's checklist.
    pub fn text(&self) -> String {
        let mut text = self.title.trim().to_string();
        if let Some(file) = self.file.as_deref().filter(|f| !f.trim().is_empty()) {
            let line = match &self.line {
                Some(serde_json::Value::Number(n)) => format!(":{n}"),
                Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
                    format!(":{}", s.trim())
                }
                _ => String::new(),
            };
            text.push_str(&format!(" ({}{line})", file.trim()));
        }
        if let Some(details) = self.details.as_deref().filter(|d| !d.trim().is_empty()) {
            text.push('\n');
            text.push_str(details.trim());
        }
        text
    }

    /// `high`, `medium` or `low`, when the reviewer gave one of them.
    pub fn severity(&self) -> Option<String> {
        let severity = self.severity.as_deref()?.trim().to_ascii_lowercase();
        matches!(severity.as_str(), "high" | "medium" | "low").then_some(severity)
    }
}

/// The ticket's changes since `base`: committed and uncommitted edits, and
/// the untracked files.
pub fn changes(ticket: &Ticket, base: &str) -> Result<(String, Vec<String>)> {
    let diff =
        String::from_utf8_lossy(&git_stdout(&ticket.worktree, &["diff", base])?).into_owned();
    let untracked = String::from_utf8_lossy(&git_stdout(
        &ticket.worktree,
        &["ls-files", "--others", "--exclude-standard"],
    )?)
    .lines()
    .map(str::to_string)
    .collect();
    Ok((diff, untracked))
}

/// The message that starts a review.
pub fn prompt(
    ticket: &Ticket,
    base: &str,
    diff: &str,
    untracked: &[String],
    plan: Option<&str>,
) -> String {
    let mut out = format!(
        "Review the changes of the Kanban ticket {:?} in {}. The ticket's changes are `git diff {base}` (committed and uncommitted edits against where it branched from its target) plus any untracked files.\n\nTicket request:\n{}\n",
        ticket.title,
        ticket.worktree.display(),
        ticket.prompt.trim()
    );
    if let Some(plan) = plan.map(str::trim).filter(|p| !p.is_empty()) {
        out.push_str(&format!("\nApproved plan:\n{plan}\n"));
    }
    if !untracked.is_empty() {
        out.push_str("\nUntracked files:\n");
        for file in untracked {
            out.push_str(&format!("- {file}\n"));
        }
    }
    if diff.trim().is_empty() {
        out.push_str("\nThe diff is empty.\n");
    } else if diff.len() > DIFF_LIMIT {
        let mut end = DIFF_LIMIT;
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        out.push_str(&format!(
            "\nThe diff is long; it is cut off below. Run `git diff {base}` to read the rest.\n\n```diff\n{}\n```\n",
            &diff[..end]
        ));
    } else {
        out.push_str(&format!("\n```diff\n{}\n```\n", diff.trim_end()));
    }
    out
}

/// The findings of the last complete `<girard_review>` block outside code
/// fences; `None` when there is none or it is not a JSON array of findings.
pub fn parse(text: &str) -> Option<Vec<Finding>> {
    /// The block's markers, and as Wisp asked for them.
    const TAGS: [(&str, &str); 2] = [
        ("<girard_review>", "</girard_review>"),
        ("<wisp_review>", "</wisp_review>"),
    ];
    let mut fence: Option<(u8, usize)> = None;
    let mut block: Option<(String, &str)> = None;
    let mut last = None;
    for line in text.lines() {
        if let Some((body, close)) = &mut block {
            if let Some(end) = line.find(*close) {
                body.push_str(&line[..end]);
                last = block.take().map(|(body, _)| body);
            } else {
                body.push_str(line);
                body.push('\n');
            }
            continue;
        }
        let trimmed = line.trim_start();
        let marker = trimmed.as_bytes().first().copied().unwrap_or_default();
        let run = trimmed.bytes().take_while(|c| *c == marker).count();
        if let Some((kind, length)) = fence {
            if marker == kind && run >= length && trimmed[run..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if matches!(marker, b'`' | b'~') && run >= 3 {
            fence = Some((marker, run));
            continue;
        }
        if let Some((start, (open, close))) = TAGS
            .iter()
            .find_map(|tags| Some((line.find(tags.0)?, *tags)))
        {
            let rest = &line[start + open.len()..];
            if let Some(end) = rest.find(close) {
                last = Some(rest[..end].to_string());
            } else {
                block = Some((format!("{rest}\n"), close));
            }
        }
    }
    let body = last?;
    let mut json = body.trim();
    // Tolerate a fenced JSON block inside the tags.
    if let Some(rest) = json.strip_prefix("```") {
        json = rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric());
        json = json.trim().strip_suffix("```").unwrap_or(json).trim();
    }
    serde_json::from_str(json).ok()
}

/// The message that asks the ticket's agent to address `items`.
/// With `push`, it also asks to commit and push the fixes, for the ticket's
/// pull request.
pub fn message(reviewer: &str, items: &[String], push: bool) -> String {
    let mut out = format!("Code review findings to address (reviewer: {reviewer}):\n");
    for (ix, item) in items.iter().enumerate() {
        out.push_str(&format!("\n{}. {}\n", ix + 1, item.trim()));
    }
    out.push_str(if push {
        "\nFix each one, run the relevant checks, commit and push the fixes to the ticket branch, and summarize what you changed."
    } else {
        "\nFix each one, run the relevant checks, and summarize what you changed."
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_last_block_outside_fences() {
        let text = "Example:\n```\n<girard_review>[{\"title\":\"fake\"}]</girard_review>\n```\nFindings:\n<girard_review>\n[{\"severity\":\"High\",\"file\":\"src/a.rs\",\"line\":4,\"title\":\"Off by one\",\"details\":\"Skips the last item.\"}]\n</girard_review>";
        let findings = parse(text).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity().as_deref(), Some("high"));
        assert_eq!(
            findings[0].text(),
            "Off by one (src/a.rs:4)\nSkips the last item."
        );
    }

    #[test]
    fn empty_fenced_and_malformed_blocks() {
        assert_eq!(
            parse("Nothing.\n<girard_review>[]</girard_review>"),
            Some(vec![])
        );
        let fenced = "<girard_review>\n```json\n[{\"title\":\"A\"}]\n```\n</girard_review>";
        assert_eq!(parse(fenced).unwrap()[0].title, "A");
        assert_eq!(parse("<girard_review>not json</girard_review>"), None);
        assert_eq!(parse("<girard_review>[{\"title\":\"open\"}]"), None);
        assert_eq!(parse("No block"), None);
        let finding = &parse("<girard_review>[{\"title\":\"B\",\"severity\":\"odd\",\"line\":\"7-9\",\"file\":\"x\"}]</girard_review>").unwrap()[0];
        assert_eq!(finding.severity(), None);
        assert_eq!(finding.text(), "B (x:7-9)");
    }

    #[test]
    fn message_numbers_the_items() {
        let text = message(
            "Codex · gpt-5",
            &["First\nwhy".into(), "Second".into()],
            false,
        );
        assert!(text.starts_with("Code review findings to address (reviewer: Codex · gpt-5):"));
        assert!(text.contains("\n1. First\nwhy\n"));
        assert!(text.contains("\n2. Second\n"));
        assert!(text.ends_with("summarize what you changed."));
        assert!(!text.contains("push"));
        let text = message("Codex · gpt-5", &["First".into()], true);
        assert!(text.contains("commit and push the fixes to the ticket branch"));
    }

    #[test]
    fn reads_findings_wisp_asked_for() {
        assert_eq!(parse("<wisp_review>[]</wisp_review>"), Some(vec![]));
        assert_eq!(parse("<wisp_review>\n[]\n</wisp_review>"), Some(vec![]));
        assert_eq!(parse("<wisp_review>[]</girard_review>"), None);
    }
}
