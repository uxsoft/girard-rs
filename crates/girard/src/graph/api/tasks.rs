//! Microsoft To Do and Planner: lists and tasks, and, once approved,
//! creating and updating them.

use serde_json::{Value, json};

use super::{arg_str, date_time, list, opt_bool, opt_str, pick, seg, top};
use crate::graph::client::{Request, json};

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "list_todo_lists" => {
            let value = json(Request::get("me/todo/lists")).await?;
            Ok(list(&value, |l| {
                pick(l, &["id", "displayName", "wellknownListName", "isOwner"])
            }))
        }
        "list_todo_tasks" => {
            let list_id = list_id(args).await?;
            let path = format!("me/todo/lists/{}/tasks", seg(&list_id));
            let mut request = Request::get(&path).query("$top", top(args, 50, 100));
            if !opt_bool(args, "include_completed").unwrap_or(false) {
                request = request.query("$filter", "status ne 'completed'");
            }
            let value = json(request).await?;
            let mut answer = list(&value, todo);
            answer["list_id"] = list_id.into();
            Ok(answer)
        }
        "create_todo_task" => {
            let list_id = list_id(args).await?;
            let mut body = json!({ "title": arg_str(args, "title")? });
            if let Some(due) = opt_str(args, "due") {
                body["dueDateTime"] = date_time(&due, None);
            }
            if let Some(text) = opt_str(args, "body") {
                body["body"] = json!({ "contentType": "text", "content": text });
            }
            if opt_bool(args, "important").unwrap_or(false) {
                body["importance"] = "high".into();
            }
            let path = format!("me/todo/lists/{}/tasks", seg(&list_id));
            let task = json(Request::post(&path, body)).await?;
            Ok(todo(&task))
        }
        "update_todo_task" => {
            let list_id = list_id(args).await?;
            let task = arg_str(args, "task_id")?;
            let mut body = json!({});
            if let Some(title) = opt_str(args, "title") {
                body["title"] = title.into();
            }
            if let Some(status) = opt_str(args, "status") {
                body["status"] = status.into();
            }
            if let Some(due) = opt_str(args, "due") {
                body["dueDateTime"] = date_time(&due, None);
            }
            let path = format!("me/todo/lists/{}/tasks/{}", seg(&list_id), seg(&task));
            let task = json(Request::patch(&path, body)).await?;
            Ok(todo(&task))
        }
        "list_planner_tasks" => {
            let value = json(Request::get("me/planner/tasks")).await?;
            let open = !opt_bool(args, "include_completed").unwrap_or(false);
            let mut answer = list(&value, |t| {
                pick(
                    t,
                    &[
                        "id",
                        "title",
                        "planId",
                        "bucketId",
                        "percentComplete",
                        "dueDateTime",
                        "priority",
                    ],
                )
            });
            if open && let Some(items) = answer["items"].as_array_mut() {
                items.retain(|t| t["percentComplete"].as_u64() != Some(100));
                answer["count"] = items.len().into();
            }
            Ok(answer)
        }
        "create_planner_task" => {
            let mut body = json!({
                "planId": arg_str(args, "plan_id")?,
                "title": arg_str(args, "title")?,
            });
            if let Some(bucket) = opt_str(args, "bucket_id") {
                body["bucketId"] = bucket.into();
            }
            if let Some(due) = opt_str(args, "due") {
                body["dueDateTime"] = due.into();
            }
            if opt_bool(args, "assign_to_me").unwrap_or(true) {
                let me = json(Request::get("me").query("$select", "id")).await?;
                if let Some(id) = me["id"].as_str() {
                    let mut assignments = serde_json::Map::new();
                    assignments.insert(
                        id.to_string(),
                        json!({
                            "@odata.type": "#microsoft.graph.plannerAssignment",
                            "orderHint": " !",
                        }),
                    );
                    body["assignments"] = assignments.into();
                }
            }
            let task = json(Request::post("planner/tasks", body)).await?;
            Ok(pick(
                &task,
                &["id", "title", "planId", "bucketId", "dueDateTime"],
            ))
        }
        _ => Err(format!("Unknown tasks tool: {name}")),
    }
}

/// `list_id`, or the id of the user's default To Do list.
async fn list_id(args: &Value) -> Result<String, String> {
    if let Some(id) = opt_str(args, "list_id") {
        return Ok(id);
    }
    let lists = json(Request::get("me/todo/lists")).await?;
    lists["value"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|l| l["wellknownListName"] == "defaultList")
        .and_then(|l| l["id"].as_str())
        .map(str::to_owned)
        .ok_or_else(|| "Couldn't find your default To Do list; pass `list_id`.".into())
}

fn todo(task: &Value) -> Value {
    let mut out = pick(
        task,
        &["id", "title", "status", "importance", "createdDateTime"],
    );
    if task["dueDateTime"].is_object() {
        out["due"] = super::utc(&task["dueDateTime"]);
    }
    if let Some(text) = task["body"]["content"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
    {
        out["body"] = crate::graph::text::cap(text, 2000).into();
    }
    out
}
