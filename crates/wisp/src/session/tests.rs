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

#[test]
fn task_summaries() {
    assert_eq!(
        tool_summary("TaskCreate", &json!({"subject": "Build it"})),
        "Build it"
    );
    assert_eq!(
        tool_summary("TaskUpdate", &json!({"taskId": 3, "status": "completed"})),
        "#3 → completed"
    );
    assert_eq!(
        tool_summary("TaskUpdate", &json!({"taskId": "4", "subject": "Renamed"})),
        "#4 → Renamed"
    );
    assert_eq!(tool_summary("TaskUpdate", &json!({"taskId": "5"})), "#5");
    assert_eq!(tool_summary("TaskGet", &json!({"taskId": 2})), "#2");
    assert_eq!(tool_summary("TaskList", &json!({})), "list todos");
}
