use super::{strip_reminders, tool_summary};
use serde_json::json;

#[test]
fn strips_system_reminders() {
    assert_eq!(
        strip_reminders("ok\n<system-reminder>x</system-reminder>\nmore"),
        "ok\n\nmore"
    );
    assert_eq!(strip_reminders("plain"), "plain");
}

#[test]
fn summaries() {
    assert_eq!(tool_summary("Bash", &json!({"command": "ls"})), "ls");
    assert_eq!(tool_summary("Read", &json!({"file_path": "/a"})), "/a");
}
