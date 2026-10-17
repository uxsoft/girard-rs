//! Desktop notifications when a session finishes its turn, needs input or
//! fails, so agents running in the background don't wait unnoticed.

use gpui_kit::component::WindowExt as _;
use gpui_kit::*;

use crate::{
    session::Status,
    store::{ChatItem, Decision},
};

const FILE: &str = "notifications.json";

/// Kept in its own file, like the appearance, so stale workspace saves
/// can't undo a change made in the settings dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NotificationPrefs {
    /// Sessions notify unless they're in view in the focused window.
    pub enabled: bool,
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        Self { enabled: true }
    }
}
impl Global for NotificationPrefs {}

pub fn init(cx: &mut App) {
    let saved = std::fs::read(crate::store::data_dir().join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    cx.set_global::<NotificationPrefs>(saved);
    #[cfg(target_os = "macos")]
    if let Some(id) = crate::app_bundle::running_bundle_id()
        && let Err(err) = notify_rust::set_application(&id)
    {
        tracing::warn!("notifications: {err}");
    }
}

pub fn preference(cx: &App) -> NotificationPrefs {
    cx.try_global::<NotificationPrefs>()
        .copied()
        .unwrap_or_default()
}

pub fn set(value: NotificationPrefs, window: &mut Window, cx: &mut App) {
    let result = serde_json::to_vec_pretty(&value)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::store::write_atomic(&crate::store::data_dir().join(FILE), &bytes));
    if let Err(err) = result {
        tracing::warn!("saving notification settings: {err:#}");
        window.push_notification(
            "Couldn't save the notification settings. The change applies until restart.",
            cx,
        );
    }
    cx.set_global(value);
}

/// What a status change is worth telling the user about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
    Finished,
    NeedsInput,
    Failed,
}

pub fn alert(previous: Status, current: Status) -> Option<Alert> {
    match (previous, current) {
        (Status::Working, Status::Idle) => Some(Alert::Finished),
        (Status::NeedsInput, Status::NeedsInput) | (Status::Error, Status::Error) => None,
        (_, Status::NeedsInput) => Some(Alert::NeedsInput),
        (_, Status::Error) => Some(Alert::Failed),
        _ => None,
    }
}

/// The notification's title and body for `alert` on a session named `name`.
pub fn message(
    alert: Alert,
    name: &str,
    items: &[ChatItem],
    error: Option<&str>,
) -> (String, String) {
    match alert {
        Alert::Finished => (
            format!("{name} finished"),
            items
                .iter()
                .rev()
                .find_map(|item| match item {
                    ChatItem::Assistant { text, .. } => first_line(text),
                    _ => None,
                })
                .unwrap_or_else(|| "The turn is done.".into()),
        ),
        Alert::NeedsInput => (format!("{name} needs your input"), pending_request(items)),
        Alert::Failed => (
            format!("{name} stopped with an error"),
            error.and_then(first_line).unwrap_or_default(),
        ),
    }
}

fn pending_request(items: &[ChatItem]) -> String {
    let request = items.iter().rev().find_map(|item| match item {
        ChatItem::Permission {
            tool_name,
            decision: Decision::Pending,
            ..
        } => Some(match tool_name.as_str() {
            "ExitPlanMode" => "A plan is ready for review.".to_string(),
            "AskUserQuestion" => "The agent has a question.".to_string(),
            tool => format!("Asks to use {tool}."),
        }),
        ChatItem::Plan {
            decision: Decision::Pending,
            ..
        } => Some("A plan is ready for review.".into()),
        ChatItem::Question {
            decision: Decision::Pending,
            ..
        } => Some("The agent has a question.".into()),
        ChatItem::McpRequest {
            decision: Decision::Pending,
            ..
        } => Some("Asks to change MCP servers.".into()),
        _ => None,
    });
    request.unwrap_or_else(|| "Waiting for you.".into())
}

/// The first non-empty line, shortened for a notification.
fn first_line(text: &str) -> Option<String> {
    const MAX: usize = 140;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.trim_start_matches(['#', '>', '-', '*', ' ']);
    Some(if line.chars().count() > MAX {
        let cut: String = line.chars().take(MAX - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        line.to_string()
    })
}

/// Shows a notification without waiting on the system's notification service.
pub fn show(title: String, body: String) {
    crate::runtime::rt().spawn_blocking(move || {
        let result = notify_rust::Notification::new()
            .appname("Wisp")
            .summary(&title)
            .body(&body)
            .show();
        if let Err(err) = result {
            tracing::warn!("notification: {err}");
        }
    });
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it brings in gpui's `test` macro, which shadows the built-in one.
    use super::{Alert, alert, first_line, message};
    use crate::{
        session::Status,
        store::{ChatItem, Decision},
    };

    #[test]
    fn alerts_on_the_transitions_that_matter() {
        use Status::*;
        assert_eq!(alert(Working, Idle), Some(Alert::Finished));
        assert_eq!(alert(Working, NeedsInput), Some(Alert::NeedsInput));
        assert_eq!(alert(Idle, NeedsInput), Some(Alert::NeedsInput));
        assert_eq!(alert(Working, Error), Some(Alert::Failed));
        assert_eq!(alert(NeedsInput, NeedsInput), None);
        assert_eq!(alert(Error, Error), None);
        assert_eq!(alert(Idle, Working), None);
        assert_eq!(alert(NeedsInput, Working), None);
        // Answering and then denying, or a restored idle session.
        assert_eq!(alert(NeedsInput, Idle), None);
        assert_eq!(alert(Idle, Idle), None);
    }

    #[test]
    fn messages_quote_the_reply_or_the_request() {
        let items = [
            ChatItem::Assistant {
                text: "Earlier".into(),
                presentation: None,
            },
            ChatItem::Assistant {
                text: "\n## Done: the tests pass now.\n\nMore detail.".into(),
                presentation: None,
            },
        ];
        assert_eq!(
            message(Alert::Finished, "Fix login", &items, None),
            (
                "Fix login finished".into(),
                "Done: the tests pass now.".into()
            )
        );
        let pending = [ChatItem::Plan {
            request_id: "1".into(),
            input: serde_json::Value::Null,
            decision: Decision::Pending,
        }];
        assert_eq!(
            message(Alert::NeedsInput, "Master", &pending, None).1,
            "A plan is ready for review."
        );
        assert_eq!(
            message(Alert::Failed, "Master", &[], Some("boom\ntrace")).1,
            "boom"
        );
        let long = "x".repeat(300);
        assert_eq!(first_line(&long).unwrap().chars().count(), 140);
    }
}
