//! Ending the shell commands of an interrupted turn.
//!
//! Codex keeps a command running when `turn/interrupt` ends the turn that
//! started it, on purpose: it stays a "background terminal" the agent can
//! come back to (openai/codex#42717). Stop in Girard means stop, so the
//! turn's own commands are ended here. Those of earlier turns, such as a dev
//! server the agent left running, are not.

use super::*;

impl Driver {
    /// Follows which commands each thread's turn starts, and ends them when
    /// the turn is interrupted. By `turn/completed` Codex has announced every
    /// one of them, and the model is no longer there to react to their end.
    pub(super) fn track_commands(&mut self, method: &str, params: &Value) {
        let thread = params["threadId"].as_str().unwrap_or(&self.thread_id);
        match method {
            "turn/started" => {
                self.commands.remove(thread);
            }
            "item/started" if params["item"]["type"] == "commandExecution" => {
                if let Some(id) = params["item"]["id"].as_str() {
                    self.commands
                        .entry(thread.to_string())
                        .or_default()
                        .insert(id.to_string());
                }
            }
            "turn/completed" => {
                let Some(commands) = self.commands.remove(thread) else {
                    return;
                };
                if params["turn"]["status"] == "interrupted" {
                    let (rpc, thread) = (self.rpc.clone(), thread.to_string());
                    tokio::spawn(async move {
                        if let Err(e) = end_commands(&rpc, &thread, &commands).await {
                            tracing::debug!("ending the interrupted turn's commands: {e:#}");
                        }
                    });
                }
            }
            _ => {}
        }
    }
}

/// Ends those of `thread`'s running commands that the items `commands` are.
async fn end_commands(rpc: &RpcClient, thread: &str, commands: &HashSet<String>) -> Result<()> {
    let mut running = Vec::new();
    let mut cursor = Value::Null;
    loop {
        let page = rpc
            .request(
                "thread/backgroundTerminals/list",
                json!({"threadId": thread, "cursor": cursor}),
            )
            .await?;
        running.extend(
            page["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t["itemId"].as_str().is_some_and(|id| commands.contains(id)))
                .filter_map(|t| Some(t["processId"].as_str()?.to_string())),
        );
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    for process in running {
        // One that can't be ended doesn't keep the others running.
        match rpc
            .request(
                "thread/backgroundTerminals/terminate",
                json!({"threadId": thread, "processId": process}),
            )
            .await
        {
            Ok(v) if v["terminated"] == true => {}
            Ok(_) => tracing::debug!("Codex didn't end command {process}"),
            Err(e) => tracing::debug!("ending command {process}: {e:#}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{super::tests::*, *};

    fn started(driver: &mut Driver, thread: &str, id: &str) {
        driver.notification(
            "item/started",
            &json!({"threadId": thread, "item": {
                "type": "commandExecution", "id": id, "command": "sleep 60", "cwd": "/"
            }}),
        );
    }

    fn completed(driver: &mut Driver, thread: &str, status: &str) {
        driver.notification(
            "turn/completed",
            &json!({"threadId": thread, "turn": {"id": "t", "status": status}}),
        );
    }

    /// Answers the list in two pages, then every terminate, echoing each
    /// request.
    const SERVER: &str = r#"
        for id in 1 2 3 4; do
            read -r line || exit
            printf '{"method":"captured","params":%s}\n' "$line"
            case $id in
                1) echo '{"id":1,"result":{"data":[
                    {"itemId":"server","processId":"7"},{"itemId":"one","processId":"8"}
                    ],"nextCursor":"more"}}' | tr -d '\n'; echo ;;
                2) echo '{"id":2,"result":{"data":[{"itemId":"two","processId":"9"}],"nextCursor":null}}' ;;
                *) printf '{"id":%s,"result":{"terminated":true}}\n' "$id" ;;
            esac
        done
        sleep 5
    "#;

    async fn nothing_sent(incoming: &mut mpsc::UnboundedReceiver<Incoming>) {
        let sent =
            tokio::time::timeout(std::time::Duration::from_millis(100), incoming.recv()).await;
        assert!(sent.is_err(), "{sent:?}");
    }

    #[tokio::test]
    async fn an_interrupted_turn_ends_its_own_commands_only() {
        let (mut driver, _events, mut incoming) = test_driver(SERVER);
        // A dev server an earlier turn left running.
        started(&mut driver, "old-thread", "server");
        completed(&mut driver, "old-thread", "completed");
        driver.notification(
            "turn/started",
            &json!({"threadId": "old-thread", "turn": {"id": "t"}}),
        );
        started(&mut driver, "old-thread", "one");
        started(&mut driver, "old-thread", "two");
        completed(&mut driver, "old-thread", "interrupted");

        let list = captured_request(&mut incoming).await;
        assert_eq!(list["method"], "thread/backgroundTerminals/list");
        assert_eq!(list["params"]["threadId"], "old-thread");
        let next = captured_request(&mut incoming).await;
        assert_eq!(next["params"]["cursor"], "more");
        for process in ["8", "9"] {
            let end = captured_request(&mut incoming).await;
            assert_eq!(end["method"], "thread/backgroundTerminals/terminate");
            assert_eq!(end["params"]["processId"], process);
        }
        nothing_sent(&mut incoming).await;
        driver.rpc.kill();
    }

    #[tokio::test]
    async fn a_turn_that_ends_by_itself_keeps_its_commands() {
        let (mut driver, _events, mut incoming) = test_driver(SERVER);
        for status in ["completed", "failed"] {
            started(&mut driver, "old-thread", "one");
            completed(&mut driver, "old-thread", status);
        }
        // Nor is Codex asked about commands a turn never started.
        completed(&mut driver, "old-thread", "interrupted");
        nothing_sent(&mut incoming).await;
        driver.rpc.kill();
    }

    #[tokio::test]
    async fn an_interrupted_subagent_ends_its_commands_in_its_own_thread() {
        let (mut driver, _events, mut incoming) = test_driver(SERVER);
        driver.subagents.insert(
            "child".into(),
            Subagent {
                call: "spawn".into(),
                // Its first turn, which ended the call, is over.
                done: true,
                ..Default::default()
            },
        );
        started(&mut driver, "child", "one");
        completed(&mut driver, "child", "interrupted");
        let list = captured_request(&mut incoming).await;
        assert_eq!(list["params"]["threadId"], "child");
        driver.rpc.kill();
    }
}
