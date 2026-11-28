//! Calls to Girard's tools that wait for the user, run as MCP tasks
//! (`io.modelcontextprotocol/tasks`) for harnesses that take them: the call
//! returns at once and the harness polls with `tasks/get`, so a question
//! left for hours doesn't run into the harness's tool timeout.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a finished task's result stays for the harness to collect.
const KEEP_FINISHED: Duration = Duration::from_secs(10 * 60);
/// How often the harness is asked to poll.
const POLL_INTERVAL_MS: u64 = 5000;
/// What a running task tells the harness.
const WAITING: &str = "Waiting for your answer in Girard";

/// The tasks of every session, by session id and task id.
#[derive(Clone, Default)]
pub struct TaskStore {
    tasks: Arc<Mutex<HashMap<(String, String), Task>>>,
}

struct Task {
    created_at: String,
    updated_at: String,
    state: State,
    /// When it stopped working, for eviction.
    finished: Option<Instant>,
    abort: Option<tokio::task::AbortHandle>,
}

enum State {
    Working,
    /// The call's `tools/call` result.
    Completed(Value),
    Cancelled,
}

impl State {
    fn status(&self) -> &'static str {
        match self {
            State::Working => "working",
            State::Completed(_) => "completed",
            State::Cancelled => "cancelled",
        }
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl TaskStore {
    /// Runs `call`, which resolves to a `tools/call` result, as a task of
    /// session `caller`, and answers with the task's handle.
    pub fn start(&self, caller: &str, call: impl Future<Output = Value> + Send + 'static) -> Value {
        let id = format!("girard-{}", uuid::Uuid::new_v4().simple());
        let created_at = now();
        let key = (caller.to_string(), id.clone());
        let mut tasks = self.lock();
        evict(&mut tasks);
        tasks.insert(
            key.clone(),
            Task {
                created_at: created_at.clone(),
                updated_at: created_at.clone(),
                state: State::Working,
                finished: None,
                abort: None,
            },
        );
        let store = self.clone();
        let handle = crate::runtime::rt().spawn(async move {
            let result = call.await;
            let mut tasks = store.lock();
            if let Some(task) = tasks.get_mut(&key)
                && matches!(task.state, State::Working)
            {
                task.state = State::Completed(result);
                task.updated_at = now();
                task.finished = Some(Instant::now());
                task.abort = None;
            }
        });
        if let Some(task) = tasks.get_mut(&(caller.to_string(), id.clone())) {
            // Already done if the call answered at once.
            if matches!(task.state, State::Working) {
                task.abort = Some(handle.abort_handle());
            }
        }
        json!({
            "resultType": "task",
            "taskId": id,
            "status": "working",
            "statusMessage": WAITING,
            "createdAt": created_at,
            "lastUpdatedAt": created_at,
            "ttlMs": null,
            "pollIntervalMs": POLL_INTERVAL_MS,
        })
    }

    /// Task `id` of session `caller` as `tasks/get` answers; `None` when
    /// there is no such task.
    pub fn get(&self, caller: &str, id: &str) -> Option<Value> {
        let mut tasks = self.lock();
        evict(&mut tasks);
        tasks
            .get(&(caller.to_string(), id.to_string()))
            .map(|task| describe(id, task))
    }

    /// Cancels task `id` of session `caller`, which ends the question or
    /// approval card it waits on; `None` when there is no such task.
    pub fn cancel(&self, caller: &str, id: &str) -> Option<Value> {
        let mut tasks = self.lock();
        let task = tasks.get_mut(&(caller.to_string(), id.to_string()))?;
        if matches!(task.state, State::Working) {
            if let Some(abort) = task.abort.take() {
                abort.abort();
            }
            task.state = State::Cancelled;
            task.updated_at = now();
            task.finished = Some(Instant::now());
        }
        Some(describe(id, task))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), Task>> {
        self.tasks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn evict(tasks: &mut HashMap<(String, String), Task>) {
    tasks.retain(|_, task| task.finished.is_none_or(|at| at.elapsed() < KEEP_FINISHED));
}

fn describe(id: &str, task: &Task) -> Value {
    let mut value = json!({
        "taskId": id,
        "status": task.state.status(),
        "createdAt": task.created_at,
        "lastUpdatedAt": task.updated_at,
        "ttlMs": null,
    });
    match &task.state {
        State::Working => {
            value["statusMessage"] = json!(WAITING);
            value["pollIntervalMs"] = json!(POLL_INTERVAL_MS);
        }
        State::Completed(result) => value["result"] = result.clone(),
        State::Cancelled => {}
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn settle() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    #[tokio::test]
    async fn tasks_complete_with_their_result() {
        let store = TaskStore::default();
        let (tx, rx) = futures::channel::oneshot::channel::<()>();
        let started = store.start("s1", async move {
            rx.await.ok();
            json!({ "content": [] })
        });
        assert_eq!(started["resultType"], "task");
        assert_eq!(started["status"], "working");
        let id = started["taskId"].as_str().unwrap().to_string();

        assert_eq!(store.get("s1", &id).unwrap()["status"], "working");
        assert!(
            store.get("s2", &id).is_none(),
            "other sessions can't see it"
        );

        tx.send(()).unwrap();
        settle().await;
        let done = store.get("s1", &id).unwrap();
        assert_eq!(done["status"], "completed");
        assert_eq!(done["result"]["content"], json!([]));
    }

    #[tokio::test]
    async fn cancelling_drops_the_call() {
        let store = TaskStore::default();
        let (tx, rx) = futures::channel::oneshot::channel::<()>();
        let started = store.start("s1", async move {
            // Holds the sender's counterpart; dropped when aborted.
            let _rx = rx;
            futures::future::pending::<Value>().await
        });
        let id = started["taskId"].as_str().unwrap().to_string();
        assert_eq!(store.cancel("s1", &id).unwrap()["status"], "cancelled");
        settle().await;
        assert!(tx.is_canceled(), "the waiting call was dropped");
        assert_eq!(store.get("s1", &id).unwrap()["status"], "cancelled");
        assert!(store.cancel("s1", "nope").is_none());
    }
}
