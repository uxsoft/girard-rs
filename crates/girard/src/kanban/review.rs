//! The Code Review stage's protocol: the harness's own review command the
//! reviewer runs, the findings read back from each harness's review, and the
//! message that hands chosen findings to the ticket's agent.
use super::Ticket;
use crate::git::git_stdout;
use agent_core::HarnessKind;
use anyhow::Result;
use serde_json::Value;
use std::path::Path;

/// The depth of Claude Code's `/code-review`.
const CLAUDE_LEVEL: &str = "high";

/// The tool Claude Code's `/code-review` reports its findings with, when
/// `CLAUDE_CODE_REPORT_FINDINGS` is set.
pub const REPORT_FINDINGS_TOOL: &str = "ReportFindings";

/// The environment that makes Claude Code's `/code-review` report its
/// findings through [`REPORT_FINDINGS_TOOL`].
pub const CLAUDE_REVIEW_ENV: (&str, &str) = ("CLAUDE_CODE_REPORT_FINDINGS", "1");

/// What Copilot's code-review agent writes when it finds nothing.
const COPILOT_CLEAN: &str = "No significant issues found";

/// One problem the reviewer reported.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Finding {
    /// `high`, `medium` or `low`.
    pub severity: Option<&'static str>,
    pub file: Option<String>,
    /// A line or a `start-end` range.
    pub line: Option<String>,
    pub title: String,
    pub details: Option<String>,
    /// What kind of problem it is, as Claude Code names it: `correctness`,
    /// `security`, `simplification`…
    pub category: Option<String>,
}

impl Finding {
    /// The editable text of the finding in the ticket's checklist.
    pub fn text(&self) -> String {
        let mut text = self.title.trim().to_string();
        if let Some(file) = self.file.as_deref().filter(|f| !f.trim().is_empty()) {
            let line = match self.line.as_deref().map(str::trim) {
                Some(line) if !line.is_empty() => format!(":{line}"),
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

    pub fn severity(&self) -> Option<String> {
        self.severity.map(str::to_string)
    }
}

/// The ticket's untracked files, which no `git diff` shows.
pub fn untracked(ticket: &Ticket) -> Result<Vec<String>> {
    Ok(String::from_utf8_lossy(&git_stdout(
        &ticket.worktree,
        &["ls-files", "--others", "--exclude-standard"],
    )?)
    .lines()
    .map(str::to_string)
    .collect())
}

/// The message that starts a review: the harness's own review command, aimed
/// at the ticket's changes since `base`.
pub fn command(
    harness: HarnessKind,
    ticket: &Ticket,
    base: &str,
    untracked: &[String],
    plan: Option<&str>,
) -> String {
    match harness {
        HarnessKind::ClaudeCode => claude_command(base, untracked),
        HarnessKind::Girard => format!(
            "/code-review {}",
            instructions(ticket, base, untracked, plan)
        ),
        HarnessKind::Codex => format!("/review {}", instructions(ticket, base, untracked, plan)),
        HarnessKind::CopilotCli => format!(
            "/review {}\nReport each issue as `## Issue: <title>` followed by `**File:** <path>:<line>`, `**Severity:** Critical, High, Medium or Low` and `**Problem:** <why it is wrong and how it fails>`. When there are none, say \"{COPILOT_CLEAN} in the reviewed changes.\"",
            instructions(ticket, base, untracked, plan)
        ),
    }
}

/// Claude Code's `/code-review`, whose argument is the review target: it
/// replaces the default scope, so it names the working tree's changes and the
/// untracked files, which no diff shows. It can't carry the ticket.
fn claude_command(base: &str, untracked: &[String]) -> String {
    /// The untracked files named in the target; it says how to list the rest.
    const NAMED: usize = 40;
    let mut out = format!(
        "/code-review {CLAUDE_LEVEL} the changes since {base}: git diff {base} (committed and uncommitted edits)"
    );
    if !untracked.is_empty() {
        out.push_str(" plus the untracked files ");
        out.push_str(&untracked[..untracked.len().min(NAMED)].join(", "));
        if untracked.len() > NAMED {
            out.push_str(&format!(
                " and {} more (git ls-files --others --exclude-standard)",
                untracked.len() - NAMED
            ));
        }
    }
    out
}

/// The review's scope and the ticket it implements, for reviewers that take
/// instructions.
fn instructions(ticket: &Ticket, base: &str, untracked: &[String], plan: Option<&str>) -> String {
    let mut out = format!(
        "Review the changes of the Kanban ticket {:?} in {}: `git diff {base}` (committed and uncommitted edits since it branched from its target) plus its untracked files. Besides bugs, report where the changes depart from the ticket's request or approved plan.\n\nTicket request:\n{}\n",
        ticket.title,
        ticket.worktree.display(),
        ticket.agent_prompt().trim()
    );
    if let Some(files) = super::attachments::files_note(ticket) {
        out.push_str(&format!("\n{files}\n"));
    }
    if let Some(plan) = plan.map(str::trim).filter(|p| !p.is_empty()) {
        out.push_str(&format!("\nApproved plan:\n{plan}\n"));
    }
    if !untracked.is_empty() {
        out.push_str("\nUntracked files:\n");
        for file in untracked {
            out.push_str(&format!("- {file}\n"));
        }
    }
    out
}

/// The findings of Claude Code's [`REPORT_FINDINGS_TOOL`] call, whose
/// `input` is `{findings: [{file, line, summary, failure_scenario, category,
/// verdict}]}`.
pub fn from_report_findings(input: &Value) -> Option<Vec<Finding>> {
    let text = |f: &Value, key: &str| {
        f.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let findings = input.get("findings")?.as_array()?;
    Some(
        findings
            .iter()
            .filter_map(|f| {
                let title = text(f, "summary").or_else(|| text(f, "short_summary"))?;
                let line = match f.get("line") {
                    Some(Value::Number(n)) => Some(n.to_string()),
                    Some(Value::String(s)) => Some(s.trim().to_string()),
                    _ => None,
                };
                Some(Finding {
                    severity: Some(claude_severity(
                        text(f, "category").as_deref(),
                        text(f, "verdict").as_deref(),
                    )),
                    file: text(f, "file"),
                    line,
                    title,
                    details: text(f, "failure_scenario"),
                    category: text(f, "category"),
                })
            })
            .collect(),
    )
}

/// Claude Code ranks findings without a severity: bugs are high unless only
/// plausible (medium), and cleanups (simplification, efficiency, reuse…) are
/// low.
fn claude_severity(category: Option<&str>, verdict: Option<&str>) -> &'static str {
    let bug = category.is_none_or(|c| {
        c.eq_ignore_ascii_case("correctness") || c.eq_ignore_ascii_case("security")
    });
    // Reviews without a verification pass leave the verdict out.
    let plausible = verdict.is_some_and(|v| v.eq_ignore_ascii_case("plausible"));
    match (bug, plausible) {
        (true, false) => "high",
        (true, true) => "medium",
        _ => "low",
    }
}

/// The findings of a Codex review, from the text it renders them as:
/// an explanation, then `Review comment:` or `Full review comments:` and a
/// `- [P1] Title — /abs/path:3-5` line per finding, its body indented by two
/// spaces. `None` when the review failed or was interrupted.
pub fn parse_codex(text: &str, worktree: &Path) -> Option<Vec<Finding>> {
    let text = text.trim();
    if text.is_empty()
        || text == "Reviewer failed to output a response."
        || text.starts_with("Review was interrupted.")
    {
        return None;
    }
    let mut findings: Vec<Finding> = Vec::new();
    let mut comments = false;
    for line in text.lines() {
        if matches!(line, "Review comment:" | "Full review comments:") {
            comments = true;
            continue;
        }
        if !comments {
            continue;
        }
        if let Some(item) = line.strip_prefix("- ") {
            findings.push(codex_finding(item, worktree));
        } else if let Some(body) = line.strip_prefix("  ")
            && let Some(finding) = findings.last_mut()
        {
            let details = finding.details.get_or_insert_default();
            details.push_str(body);
            details.push('\n');
        }
    }
    for finding in &mut findings {
        finding.details = finding
            .details
            .take()
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty());
    }
    Some(findings)
}

/// `[P1] Title — /abs/path:3-5`.
fn codex_finding(item: &str, worktree: &Path) -> Finding {
    let (title, location) = item.rsplit_once(" — ").unwrap_or((item, ""));
    let mut finding = Finding {
        title: title.trim().to_string(),
        ..Default::default()
    };
    if let Some(rest) = finding.title.strip_prefix("[P")
        && let Some((priority, title)) = rest.split_once(']')
        && let Ok(priority) = priority.parse::<u8>()
    {
        finding.severity = Some(match priority {
            0 | 1 => "high",
            2 => "medium",
            _ => "low",
        });
        finding.title = title.trim().to_string();
    }
    let (path, range) = location.rsplit_once(':').unwrap_or((location, ""));
    if !path.trim().is_empty() {
        let path = Path::new(path.trim());
        finding.file = Some(
            path.strip_prefix(worktree)
                .unwrap_or(path)
                .display()
                .to_string(),
        );
        finding.line = match range.split_once('-') {
            Some((start, end)) if start == end => Some(start.to_string()),
            _ if !range.is_empty() => Some(range.to_string()),
            _ => None,
        };
    }
    finding
}

/// The findings of Copilot's code-review agent, from its Markdown: an
/// `## Issue: Title` heading per finding with `**File:** path:line`,
/// `**Severity:** High` and the explanation under it. `None` when the reply
/// holds neither issues nor the agent's all-clear.
pub fn parse_copilot(text: &str) -> Option<Vec<Finding>> {
    let mut findings: Vec<Finding> = Vec::new();
    let mut current: Option<Finding> = None;
    let finish = |finding: Option<Finding>, findings: &mut Vec<Finding>| {
        if let Some(mut finding) = finding {
            finding.details = finding
                .details
                .map(|d| d.trim().to_string())
                .filter(|d| !d.is_empty());
            findings.push(finding);
        }
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(title) = issue_heading(trimmed) {
            finish(current.take(), &mut findings);
            current = Some(Finding {
                title,
                ..Default::default()
            });
            continue;
        }
        if trimmed.starts_with('#') || trimmed == "---" {
            finish(current.take(), &mut findings);
            continue;
        }
        let Some(finding) = current.as_mut() else {
            continue;
        };
        if let Some(value) = field(trimmed, "File") {
            let value = value.trim_matches('`');
            let (path, line) = match value.rsplit_once(':') {
                Some((path, line))
                    if !line.is_empty() && line.chars().all(|c| c.is_ascii_digit() || c == '-') =>
                {
                    (path, Some(line.to_string()))
                }
                _ => (value, None),
            };
            finding.file = Some(path.trim_matches('`').to_string());
            finding.line = line;
        } else if let Some(value) = field(trimmed, "Severity") {
            let word = value.split_whitespace().next().unwrap_or_default();
            finding.severity = match word.to_ascii_lowercase().as_str() {
                "critical" | "high" => Some("high"),
                "medium" => Some("medium"),
                "low" => Some("low"),
                _ => None,
            };
        } else {
            let details = finding.details.get_or_insert_default();
            details.push_str(line);
            details.push('\n');
        }
    }
    finish(current, &mut findings);
    if findings.is_empty()
        && !text
            .to_ascii_lowercase()
            .contains(&COPILOT_CLEAN.to_ascii_lowercase())
    {
        return None;
    }
    Some(findings)
}

/// The title of an `## Issue: Title` or `### Issue 2: Title` heading.
fn issue_heading(line: &str) -> Option<String> {
    let rest = line.strip_prefix("##")?.trim_start_matches('#').trim();
    let rest = rest.strip_prefix("Issue")?;
    let (number, title) = rest.split_once(':')?;
    if !number
        .trim()
        .trim_start_matches('#')
        .chars()
        .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(title.trim().to_string()).filter(|t| !t.is_empty())
}

/// The value of a `**Name:** value` (or `- **Name**: value`) line.
fn field<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    let line = line
        .strip_prefix("- ")
        .or_else(|| line.strip_prefix("* "))
        .unwrap_or(line);
    let value = line
        .strip_prefix(&format!("**{name}:**"))
        .or_else(|| line.strip_prefix(&format!("**{name}**:")))?;
    Some(value.trim())
}

/// The findings of a checklist that go to the agent: checked, with words.
pub fn checked(findings: &[crate::store::ReviewItem]) -> Vec<String> {
    findings
        .iter()
        .filter(|f| f.checked && !f.text.trim().is_empty())
        .map(|f| f.text.clone())
        .collect()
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
    use serde_json::json;

    fn ticket() -> Ticket {
        let project = crate::store::ProjectRecord::new("Project".into(), "/project".into());
        let mut ticket = Ticket::new(
            &project,
            "Add sums".into(),
            " Add an add function. ".into(),
            Default::default(),
        );
        ticket.worktree = "/work/t".into();
        ticket
    }

    #[test]
    fn commands_per_harness() {
        let ticket = ticket();
        let untracked = ["new.rs".to_string()];
        assert_eq!(
            command(HarnessKind::ClaudeCode, &ticket, "abc123", &untracked, None),
            "/code-review high the changes since abc123: git diff abc123 (committed and uncommitted edits) plus the untracked files new.rs"
        );
        assert_eq!(
            command(HarnessKind::ClaudeCode, &ticket, "abc123", &[], None),
            "/code-review high the changes since abc123: git diff abc123 (committed and uncommitted edits)"
        );
        let many: Vec<String> = (0..42).map(|i| format!("f{i}")).collect();
        assert!(
            command(HarnessKind::ClaudeCode, &ticket, "abc123", &many, None)
                .ends_with(", f39 and 2 more (git ls-files --others --exclude-standard)")
        );
        let codex = command(
            HarnessKind::Codex,
            &ticket,
            "abc123",
            &untracked,
            Some("1. Write it."),
        );
        assert!(codex.starts_with(
            "/review Review the changes of the Kanban ticket \"Add sums\" in /work/t: `git diff abc123`"
        ));
        assert!(codex.contains("\n\nTicket request:\nAdd an add function.\n"));
        assert!(codex.contains("\nApproved plan:\n1. Write it.\n"));
        assert!(codex.contains("\nUntracked files:\n- new.rs\n"));
        let copilot = command(HarnessKind::CopilotCli, &ticket, "abc123", &[], None);
        assert!(copilot.starts_with("/review Review the changes"));
        assert!(!copilot.contains("Approved plan"));
        assert!(copilot.contains("`## Issue: <title>`"));
    }

    #[test]
    fn claude_report_findings() {
        let input = json!({"level": "high", "findings": [
            {"file": "src/a.rs", "line": 4, "summary": "Off by one", "failure_scenario": "Skips the last item.", "category": "correctness", "verdict": "CONFIRMED"},
            {"file": "src/b.rs", "summary": "Maybe racy", "failure_scenario": "Two writers.", "verdict": "PLAUSIBLE"},
            {"file": "src/c.rs", "line": 9, "summary": "Reuse the helper", "failure_scenario": "Duplicate code.", "category": "reuse", "verdict": "CONFIRMED"},
            {"file": "src/d.rs", "failure_scenario": "No summary"},
            {"file": "src/e.rs", "summary": "Unverified bug", "failure_scenario": "x", "category": "correctness"},
        ]});
        let findings = from_report_findings(&input).unwrap();
        assert_eq!(findings.len(), 4);
        assert_eq!(findings[0].severity(), Some("high".into()));
        assert_eq!(
            findings[0].text(),
            "Off by one (src/a.rs:4)\nSkips the last item."
        );
        assert_eq!(findings[1].severity, Some("medium"));
        assert_eq!(findings[1].text(), "Maybe racy (src/b.rs)\nTwo writers.");
        assert_eq!(findings[2].severity, Some("low"));
        assert_eq!(findings[3].severity, Some("high"));
        assert_eq!(from_report_findings(&json!({"findings": []})), Some(vec![]));
        assert_eq!(from_report_findings(&json!({"level": "high"})), None);
    }

    #[test]
    fn codex_rendered_reviews() {
        let worktree = Path::new("/work/t");
        let one = "The patch has a bug.\n\nReview comment:\n\n- [P1] Off by one — /work/t/src/a.rs:4-4\n  Skips the last item.\n  \n  Use `..=`.";
        let findings = parse_codex(one, worktree).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].severity, Some("high"));
        assert_eq!(
            findings[0].text(),
            "Off by one (src/a.rs:4)\nSkips the last item.\n\nUse `..=`."
        );
        let several = "Two problems.\n\nFull review comments:\n\n- [P2] Slow loop — /work/t/b.rs:3-9\n  Quadratic.\n\n- [P3] Typo in a — b — /elsewhere/c.rs:1-1\n  Says teh.";
        let findings = parse_codex(several, worktree).unwrap();
        assert_eq!(findings[0].severity, Some("medium"));
        assert_eq!(findings[0].text(), "Slow loop (b.rs:3-9)\nQuadratic.");
        assert_eq!(findings[1].severity, Some("low"));
        assert_eq!(
            findings[1].text(),
            "Typo in a — b (/elsewhere/c.rs:1)\nSays teh."
        );
        assert_eq!(
            parse_codex("The patch looks correct.", worktree),
            Some(vec![])
        );
        assert_eq!(
            parse_codex("Reviewer failed to output a response.", worktree),
            None
        );
        assert_eq!(
            parse_codex(
                "Review was interrupted. Please re-run /review and wait for it to complete.",
                worktree
            ),
            None
        );
    }

    #[test]
    fn copilot_markdown_reviews() {
        let text = "I reviewed the diff.\n\n## Issue: Off by one\n**File:** `src/a.rs:4`\n**Severity:** High\n**Problem:** Skips the last item.\n**Evidence:** The range is exclusive.\n\n### Issue 2: Leaks a handle\n- **File**: src/b.rs\n- **Severity**: Critical\nNever closed.\n\n## Issue: Naming\n**File:** src/c.rs:3-5\n**Severity:** Low\nUnclear.\n\n## Summary\nThree issues.";
        let findings = parse_copilot(text).unwrap();
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].severity, Some("high"));
        assert_eq!(
            findings[0].text(),
            "Off by one (src/a.rs:4)\n**Problem:** Skips the last item.\n**Evidence:** The range is exclusive."
        );
        assert_eq!(findings[1].severity, Some("high"));
        assert_eq!(
            findings[1].text(),
            "Leaks a handle (src/b.rs)\nNever closed."
        );
        assert_eq!(findings[2].severity, Some("low"));
        assert_eq!(findings[2].text(), "Naming (src/c.rs:3-5)\nUnclear.");
        assert_eq!(
            parse_copilot("No significant issues found in the reviewed changes."),
            Some(vec![])
        );
        assert_eq!(parse_copilot("The code looks fine to me."), None);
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
}
