//! Desktop notifications when a session finishes its turn, needs input or
//! fails, so agents running in the background don't wait unnoticed.

use gpui_kit::*;

use crate::{
    session::Status,
    store::{ChatItem, Decision, SettingFile},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct NotificationPrefs {
    /// Sessions notify unless they're in view in the focused window.
    pub enabled: bool,
    /// Which alerts notify while `enabled`.
    pub finished: bool,
    pub needs_input: bool,
    pub failed: bool,
    /// The number of sessions that need you on the app's icon, whether or not
    /// notifications are `enabled`.
    pub badge: bool,
}

impl Default for NotificationPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            finished: true,
            needs_input: true,
            failed: true,
            badge: true,
        }
    }
}

impl NotificationPrefs {
    /// Whether `alert` sends a notification.
    pub fn wants(self, alert: Alert) -> bool {
        self.enabled && *self.event(alert)
    }

    pub fn event(&self, alert: Alert) -> &bool {
        match alert {
            Alert::Finished => &self.finished,
            Alert::NeedsInput => &self.needs_input,
            Alert::Failed => &self.failed,
        }
    }

    pub fn event_mut(&mut self, alert: Alert) -> &mut bool {
        match alert {
            Alert::Finished => &mut self.finished,
            Alert::NeedsInput => &mut self.needs_input,
            Alert::Failed => &mut self.failed,
        }
    }
}
impl Global for NotificationPrefs {}

impl SettingFile for NotificationPrefs {
    const FILE: &'static str = "notifications.json";
    const WHAT: &'static str = "the notification settings";
}

pub fn init(cx: &mut App) {
    cx.set_global(NotificationPrefs::load());
    // What desktops show notifications under; macOS takes the bundle's.
    cx.set_app_identity(crate::APP_ID, "Girard");
}

pub fn preference(cx: &App) -> NotificationPrefs {
    cx.try_global::<NotificationPrefs>()
        .copied()
        .unwrap_or_default()
}

pub fn set(value: NotificationPrefs, window: &mut Window, cx: &mut App) {
    value.save(window, cx);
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
pub fn message<'a, I>(alert: Alert, name: &str, items: I, error: Option<&str>) -> (String, String)
where
    I: IntoIterator<Item = &'a ChatItem>,
    I::IntoIter: DoubleEndedIterator,
{
    match alert {
        Alert::Finished => (
            format!("{name} finished"),
            items
                .into_iter()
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

pub(crate) fn pending_request<'a>(
    items: impl IntoIterator<Item = &'a ChatItem, IntoIter: DoubleEndedIterator>,
) -> String {
    let request = items.into_iter().rev().find_map(|item| match item {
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
            request,
            decision: Decision::Pending,
            ..
        } => Some(if crate::graph_card::GraphRequestView::is(request) {
            "Asks to send or change something in Microsoft 365.".into()
        } else {
            "Asks to change MCP servers.".into()
        }),
        ChatItem::ComputerAccess {
            decision: Decision::Pending,
            ..
        } => Some("Asks to use your computer.".into()),
        ChatItem::Elicitation {
            request,
            decision: Decision::Pending,
            ..
        } => Some(format!("{} needs your input.", request.server)),
        _ => None,
    });
    request.unwrap_or_else(|| "Waiting for you.".into())
}

/// The first non-empty line, shortened for a notification.
fn first_line(text: &str) -> Option<String> {
    const MAX: usize = 140;
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = line.trim_start_matches(['#', '>', '-', '*', ' ']);
    let cut = crate::text::prefix_chars(line, MAX - 1);
    Some(if line.chars().count() > MAX {
        format!("{}…", cut.trim_end())
    } else {
        line.to_string()
    })
}

/// Shows a notification about session `session_id`; clicking it opens that
/// conversation (see [`on_click`]). Where desktops can, it replaces the
/// session's last one.
pub fn show(session_id: &str, title: String, body: String, cx: &App) {
    cx.show_system_notification(SystemNotification {
        tag: session_id.to_string().into(),
        title: title.into(),
        body: body.into(),
        actions: Vec::new(),
    });
}

/// Runs `open` with the session id of each notification clicked.
pub fn on_click(cx: &App, open: impl Fn(&str, &mut App) + 'static) {
    cx.on_system_notification_response(move |response, cx| open(&response.tag, cx));
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it brings in gpui's `test` macro, which shadows the built-in one.
    use super::{Alert, NotificationPrefs, alert, first_line, message};
    use crate::{
        session::Status,
        store::{ChatItem, Decision},
    };

    #[test]
    fn each_alert_can_be_turned_off() {
        // Settings saved before per-alert choices keep every alert on.
        let saved: NotificationPrefs = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(saved.wants(Alert::Finished) && saved.wants(Alert::Failed));
        assert!(saved.badge, "the app icon's badge is on until turned off");
        let mut prefs = NotificationPrefs::default();
        *prefs.event_mut(Alert::Finished) = false;
        assert!(!prefs.wants(Alert::Finished));
        assert!(prefs.wants(Alert::NeedsInput));
        prefs.enabled = false;
        assert!(!prefs.wants(Alert::NeedsInput));
        assert!(prefs.badge, "the badge doesn't follow notifications");
    }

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
            message(Alert::NeedsInput, "Orchestrator", &pending, None).1,
            "A plan is ready for review."
        );
        assert_eq!(
            message(Alert::Failed, "Orchestrator", &[], Some("boom\ntrace")).1,
            "boom"
        );
        let long = "x".repeat(300);
        assert_eq!(first_line(&long).unwrap().chars().count(), 140);
    }
}
