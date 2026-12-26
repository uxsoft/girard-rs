//! The agent's task list, read back from its transcript: Claude Code's
//! `TodoWrite` (which Codex and Copilot CLI plans are mapped onto) replaces
//! the list, and its newer `TaskCreate` / `TaskUpdate` edit it item by item.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::store::ChatItem;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

impl TodoStatus {
    fn parse(status: &str) -> Option<Self> {
        match status {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Todo {
    /// `TaskCreate`'s id, which `TaskUpdate` names.
    id: Option<String>,
    pub content: String,
    /// The present-tense label shown while the item is in progress.
    pub active_form: String,
    pub status: TodoStatus,
}

/// How far `todos` are: how many are done, and the task under way or next.
/// `None` when there's nothing to show: no list, or all of it done while the
/// agent isn't `busy`.
pub fn progress(todos: &[Todo], busy: bool) -> Option<(usize, Option<String>)> {
    let done = todos
        .iter()
        .filter(|t| t.status == TodoStatus::Completed)
        .count();
    if todos.is_empty() || (done == todos.len() && !busy) {
        return None;
    }
    let find = |status| todos.iter().find(|t| t.status == status);
    let step = find(TodoStatus::InProgress)
        .map(|t| t.active_form.clone())
        .or_else(|| find(TodoStatus::Pending).map(|t| format!("Next: {}", t.content)));
    Some((done, step))
}

/// The latest task list of the main agent (subagents' are left out), or
/// `None` when it never made one.
pub fn todos<'a>(items: impl IntoIterator<Item = &'a ChatItem>) -> Option<Vec<Todo>> {
    let mut list: Option<Vec<Todo>> = None;
    for item in items {
        let ChatItem::Tool {
            name,
            input,
            result,
            is_error: false,
            nested: false,
            ..
        } = item
        else {
            continue;
        };
        match name.as_str() {
            "TodoWrite" => list = Some(todo_write(input)),
            "TaskCreate" => {
                let list = list.get_or_insert_default();
                let content = text(&input["subject"]).unwrap_or_default();
                let id = result
                    .as_deref()
                    .and_then(created_id)
                    .unwrap_or_else(|| (list.len() + 1).to_string());
                list.push(Todo {
                    id: Some(id),
                    active_form: text(&input["activeForm"]).unwrap_or_else(|| content.clone()),
                    content,
                    status: TodoStatus::Pending,
                });
            }
            "TaskUpdate" => {
                let Some(list) = list.as_mut() else { continue };
                let id = match &input["taskId"] {
                    Value::Number(n) => n.to_string(),
                    other => text(other).unwrap_or_default(),
                };
                let Some(ix) = list.iter().position(|t| t.id.as_deref() == Some(&id)) else {
                    continue;
                };
                if input["status"] == "deleted" {
                    list.remove(ix);
                    continue;
                }
                let todo = &mut list[ix];
                if let Some(status) = input["status"].as_str().and_then(TodoStatus::parse) {
                    todo.status = status;
                }
                if let Some(subject) = text(&input["subject"]) {
                    todo.content = subject;
                }
                if let Some(active) = text(&input["activeForm"]) {
                    todo.active_form = active;
                }
            }
            _ => {}
        }
    }
    list
}

fn todo_write(input: &Value) -> Vec<Todo> {
    input["todos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let content = text(&t["content"])?;
            Some(Todo {
                id: None,
                active_form: text(&t["activeForm"]).unwrap_or_else(|| content.clone()),
                content,
                status: t["status"]
                    .as_str()
                    .and_then(TodoStatus::parse)
                    .unwrap_or(TodoStatus::Pending),
            })
        })
        .collect()
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The id in `TaskCreate`'s result, e.g. `Task #3 created successfully: …`.
fn created_id(result: &str) -> Option<String> {
    let rest = &result[result.find('#')? + 1..];
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then_some(digits)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tool(name: &str, input: Value, result: Option<&str>) -> ChatItem {
        ChatItem::Tool {
            id: format!("{name}-{input}"),
            name: name.into(),
            input,
            result: result.map(str::to_string),
            images: Vec::new(),
            is_error: false,
            nested: false,
            edit: None,
        }
    }

    fn summary(list: &[Todo]) -> Vec<(&str, TodoStatus)> {
        list.iter()
            .map(|t| (t.content.as_str(), t.status))
            .collect()
    }

    #[test]
    fn todo_write_replaces_the_list() {
        let items = [
            tool(
                "TodoWrite",
                json!({"todos": [{"content": "Old", "status": "pending", "activeForm": "Olding"}]}),
                None,
            ),
            tool(
                "TodoWrite",
                json!({"todos": [
                    {"content": "Read", "status": "completed", "activeForm": "Reading"},
                    {"content": "Fix", "status": "in_progress", "activeForm": "Fixing"},
                    {"content": "  ", "status": "pending"},
                    {"content": "Test", "status": "bogus"},
                ]}),
                None,
            ),
        ];
        let list = todos(&items).unwrap();
        assert_eq!(
            summary(&list),
            [
                ("Read", TodoStatus::Completed),
                ("Fix", TodoStatus::InProgress),
                ("Test", TodoStatus::Pending),
            ]
        );
        assert_eq!(list[1].active_form, "Fixing");
        assert_eq!(list[2].active_form, "Test");
    }

    #[test]
    fn tasks_are_created_updated_and_deleted() {
        let items = [
            tool(
                "TaskCreate",
                json!({"subject": "Read", "description": "", "activeForm": "Reading"}),
                Some("Task #1 created successfully: Read"),
            ),
            tool(
                "TaskCreate",
                json!({"subject": "Fix"}),
                Some("Task #2 created successfully: Fix"),
            ),
            tool("TaskCreate", json!({"subject": "Drop"}), None),
            tool(
                "TaskUpdate",
                json!({"taskId": "1", "status": "completed"}),
                None,
            ),
            tool(
                "TaskUpdate",
                json!({"taskId": 2, "status": "in_progress", "subject": "Fix it"}),
                None,
            ),
            tool(
                "TaskUpdate",
                json!({"taskId": "3", "status": "deleted"}),
                None,
            ),
            tool(
                "TaskUpdate",
                json!({"taskId": "9", "status": "completed"}),
                None,
            ),
        ];
        let list = todos(&items).unwrap();
        assert_eq!(
            summary(&list),
            [
                ("Read", TodoStatus::Completed),
                ("Fix it", TodoStatus::InProgress)
            ]
        );
        assert_eq!(list[0].active_form, "Reading");
    }

    #[test]
    fn subagent_and_failed_calls_are_ignored() {
        let mut nested = tool(
            "TodoWrite",
            json!({"todos": [{"content": "Sub", "status": "pending"}]}),
            None,
        );
        if let ChatItem::Tool { nested, .. } = &mut nested {
            *nested = true;
        }
        let mut failed = tool(
            "TodoWrite",
            json!({"todos": [{"content": "Bad", "status": "pending"}]}),
            None,
        );
        if let ChatItem::Tool { is_error, .. } = &mut failed {
            *is_error = true;
        }
        assert_eq!(todos(&[nested, failed]), None);
        assert_eq!(todos(&[]), None);
    }
}
