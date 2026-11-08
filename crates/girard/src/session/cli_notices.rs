//! Claude Code's `system` messages meant for the user: its notifications,
//! informational lines, API retries and model fallbacks, shown as notices.

use super::*;

/// What a `system` message shows: its notice, and the key that keeps a
/// repeat within the turn from showing twice.
#[derive(Debug, PartialEq)]
pub(super) enum CliNotice {
    Show {
        kind: NoticeKind,
        text: String,
        key: Option<String>,
    },
    /// An API retry, which replaces the turn's previous one.
    Retry(String),
}

/// The notice for a `system` message of `subtype`, if it has one.
pub(super) fn cli_notice(subtype: &str, raw: &Value) -> Option<CliNotice> {
    let text = |k: &str| {
        raw[k]
            .as_str()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };
    match subtype {
        "notification" => {
            let kind = match (raw["color"].as_str(), raw["priority"].as_str()) {
                (Some("error"), _) => NoticeKind::Error,
                (Some("warning"), _) | (_, Some("high" | "immediate")) => NoticeKind::Warning,
                _ => NoticeKind::Info,
            };
            Some(CliNotice::Show {
                kind,
                text: text("text")?,
                key: text("key").map(|k| format!("notification:{k}")),
            })
        }
        "informational" => {
            let kind = match raw["level"].as_str() {
                Some("warning") => NoticeKind::Warning,
                Some("notice" | "suggestion") => NoticeKind::Info,
                // The CLI shows `info` only in its transcript mode.
                _ => return None,
            };
            let content = text("content")?;
            let key = match text("tool_use_id") {
                Some(id) => format!("informational:{id}"),
                None => format!("informational:{content}"),
            };
            Some(CliNotice::Show {
                kind,
                text: content,
                key: Some(key),
            })
        }
        "api_retry" => {
            let attempt = raw["attempt"].as_u64().unwrap_or(1);
            let mut what = match raw["max_retries"].as_u64() {
                Some(max) => format!("attempt {attempt} of {max}"),
                None => format!("attempt {attempt}"),
            };
            if let Some(status) = raw["error_status"].as_u64() {
                what.push_str(&format!(", HTTP {status}"));
            }
            let delay = raw["retry_delay_ms"].as_u64().unwrap_or(0) as f64 / 1000.0;
            Some(CliNotice::Retry(format!(
                "Retrying the API request ({what}) in {delay:.0}s"
            )))
        }
        "model_fallback" => {
            let text = text("content").unwrap_or_else(|| {
                format!(
                    "Switched from {} to {} ({})",
                    raw["original_model"].as_str().unwrap_or("the model"),
                    raw["fallback_model"]
                        .as_str()
                        .unwrap_or("the fallback model"),
                    raw["trigger"]
                        .as_str()
                        .unwrap_or("fallback")
                        .replace('_', " ")
                )
            });
            Some(CliNotice::Show {
                kind: NoticeKind::Warning,
                text,
                key: None,
            })
        }
        _ => None,
    }
}

/// The notice for a `task_notification` about background task `task`:
/// what finished, as the CLI sums it up. `None` for tasks that weren't in
/// the background, such as a sub-agent's own commands.
pub(super) fn task_notice(
    task: Option<&agent_core::BackgroundTask>,
    raw: &Value,
) -> Option<String> {
    let task = task?;
    let status = raw["status"].as_str().unwrap_or("finished");
    let summary = raw["summary"].as_str().map(str::trim).unwrap_or_default();
    Some(match task.kind.as_str() {
        // "Background command "…" completed (exit code 0)"
        "local_bash" if matches!(status, "completed" | "failed") && !summary.is_empty() => {
            summary.to_string()
        }
        "local_bash" => format!("Background command \"{}\" {status}", task.description),
        // An agent's summary is its reply, which follows anyway.
        "local_agent" => format!("Background agent \"{}\" {status}", task.description),
        _ => format!("Background task \"{}\" {status}", task.description),
    })
}

impl Session {
    /// Shows the notice of a harness `system` message, if it has one.
    pub(super) fn system_message(&mut self, subtype: &str, raw: &Value) -> bool {
        match cli_notice(subtype, raw) {
            Some(CliNotice::Show { kind, text, key }) => {
                if let Some(key) = key
                    && !self.cli_notices.insert(key)
                {
                    return false;
                }
                self.notice(kind, text);
                true
            }
            Some(CliNotice::Retry(text)) => {
                let notice = ChatItem::Notice {
                    kind: NoticeKind::Warning,
                    text,
                    action: None,
                };
                match self.retry_notice {
                    Some(ix)
                        if matches!(
                            self.record.items.get(ix),
                            Some(ChatItem::Notice {
                                kind: NoticeKind::Warning,
                                ..
                            })
                        ) =>
                    {
                        self.record.items.set(ix, notice);
                        self.touch(ix);
                    }
                    _ => self.retry_notice = Some(self.push(notice)),
                }
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    fn show(kind: NoticeKind, text: &str, key: Option<&str>) -> Option<CliNotice> {
        Some(CliNotice::Show {
            kind,
            text: text.into(),
            key: key.map(str::to_string),
        })
    }

    #[test]
    fn notifications_follow_color_and_priority() {
        let n = |color: Option<&str>, priority: &str| {
            let mut raw = json!({"key": "k", "text": " Hi ", "priority": priority});
            if let Some(color) = color {
                raw["color"] = json!(color);
            }
            cli_notice("notification", &raw)
        };
        assert_eq!(
            n(Some("error"), "low"),
            show(NoticeKind::Error, "Hi", Some("notification:k"))
        );
        assert_eq!(
            n(Some("warning"), "low"),
            show(NoticeKind::Warning, "Hi", Some("notification:k"))
        );
        assert_eq!(
            n(None, "immediate"),
            show(NoticeKind::Warning, "Hi", Some("notification:k"))
        );
        assert_eq!(
            n(None, "medium"),
            show(NoticeKind::Info, "Hi", Some("notification:k"))
        );
        assert_eq!(cli_notice("notification", &json!({"text": "  "})), None);
    }

    #[test]
    fn informational_skips_transcript_only_lines() {
        assert_eq!(
            cli_notice("informational", &json!({"content": "x", "level": "info"})),
            None
        );
        assert_eq!(
            cli_notice(
                "informational",
                &json!({"content": "Careful", "level": "warning", "tool_use_id": "t1"})
            ),
            show(NoticeKind::Warning, "Careful", Some("informational:t1"))
        );
        assert_eq!(
            cli_notice(
                "informational",
                &json!({"content": "Tip", "level": "suggestion"})
            ),
            show(NoticeKind::Info, "Tip", Some("informational:Tip"))
        );
    }

    #[test]
    fn retries_and_fallbacks() {
        assert_eq!(
            cli_notice(
                "api_retry",
                &json!({"attempt": 2, "max_retries": 10, "retry_delay_ms": 4000, "error_status": 529, "error": "overloaded"})
            ),
            Some(CliNotice::Retry(
                "Retrying the API request (attempt 2 of 10, HTTP 529) in 4s".into()
            ))
        );
        assert_eq!(
            cli_notice(
                "model_fallback",
                &json!({"trigger": "overloaded", "original_model": "a", "fallback_model": "b", "content": ""})
            ),
            show(
                NoticeKind::Warning,
                "Switched from a to b (overloaded)",
                None
            )
        );
        assert_eq!(cli_notice("status", &json!({})), None);
    }

    #[test]
    fn background_tasks_say_what_finished() {
        let task = |kind: &str| agent_core::BackgroundTask {
            id: "t".into(),
            kind: kind.into(),
            description: "Run the tests".into(),
        };
        let raw = json!({"task_id": "t", "status": "completed", "summary": "Background command \"Run the tests\" completed (exit code 0)"});
        assert_eq!(
            task_notice(Some(&task("local_bash")), &raw).as_deref(),
            Some("Background command \"Run the tests\" completed (exit code 0)")
        );
        assert_eq!(
            task_notice(
                Some(&task("local_agent")),
                &json!({"status": "completed", "summary": "DONE"})
            )
            .as_deref(),
            Some("Background agent \"Run the tests\" completed")
        );
        assert_eq!(
            task_notice(Some(&task("monitor")), &json!({"status": "killed"})).as_deref(),
            Some("Background task \"Run the tests\" killed")
        );
        assert_eq!(
            task_notice(
                Some(&task("local_bash")),
                &json!({"status": "stopped", "summary": "Run the tests"})
            )
            .as_deref(),
            Some("Background command \"Run the tests\" stopped")
        );
        // A sub-agent's own command, never in the background.
        assert_eq!(task_notice(None, &raw), None);
    }
}
