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
            // Planner can't filter by completion, so pages are read here
            // until enough open tasks turn up, and `next` goes on from
            // where that stopped.
            let open = !opt_bool(args, "include_completed").unwrap_or(false);
            let want = args
                .get("top")
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 200) as usize;
            let mut items: Vec<Value> = Vec::new();
            let mut next = args
                .get("next")
                .and_then(Value::as_str)
                .filter(|n| !n.is_empty())
                .map(str::to_owned);
            let mut first = next.is_none();
            for _ in 0..MAX_PLANNER_PAGES {
                let value = match (&next, first) {
                    (_, true) => json(Request::get("me/planner/tasks")).await?,
                    (Some(link), false) => json(Request::follow(link)).await?,
                    (None, false) => break,
                };
                first = false;
                items.extend(
                    value["value"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|t| !open || t["percentComplete"].as_u64() != Some(100))
                        .map(planner_task),
                );
                next = value["@odata.nextLink"].as_str().map(str::to_owned);
                if items.len() >= want || next.is_none() {
                    break;
                }
            }
            let mut answer = json!({ "count": items.len(), "items": items });
            if let Some(next) = next {
                answer["next"] = next.into();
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

/// Most pages of Planner tasks one `list_planner_tasks` call reads.
const MAX_PLANNER_PAGES: usize = 10;

fn planner_task(task: &Value) -> Value {
    pick(
        task,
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
