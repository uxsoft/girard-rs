//! The session's MCP servers: Girard's own (tickets, questions, the canvas,
//! web search, skills, wake-ups...), the browser's, and the user's. Their
//! tools reach the model as `mcp__<server>__<tool>`, as Claude Code names
//! them, so Girard shows each with its server's badge.

use std::{sync::Arc, time::Duration};

use agent_core::{ElicitationAction, ElicitationRequest, Event, ImageData, SpawnRequest};
use mcp_client::{Client, Handler};
use model_gateway::ir;
use serde_json::{Value, json};

use crate::{
    FULL_ACCESS,
    agent::Ctx,
    process::{CancelToken, Shared},
    tools::{self, Env, ToolOutput},
};

/// How long a tool call may take when its server doesn't say.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(600);

struct Tool {
    /// The name the model calls it by.
    name: String,
    /// The server's own name for it.
    original: String,
    spec: ir::Tool,
}

struct Server {
    key: String,
    trusted: bool,
    timeout: Duration,
    client: Client,
    tools: Vec<Tool>,
}

/// The session's MCP servers.
#[derive(Default)]
pub struct Hub {
    servers: Vec<Server>,
    problems: Vec<(String, String)>,
}

/// `mcp__<key>__<tool>`, made a name the model APIs accept.
fn flat_name(key: &str, tool: &str) -> String {
    let name: String = format!("mcp__{key}__{tool}")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    name.chars().take(64).collect()
}

/// Asks the user what an MCP server wants to know, through Girard's card.
fn elicitation_handler(shared: Arc<Shared>, server: String) -> Handler {
    Arc::new(move |method, params| {
        let shared = shared.clone();
        let server = server.clone();
        Box::pin(async move {
            if method != "elicitation/create" {
                return Err((
                    mcp_client::protocol::METHOD_NOT_FOUND,
                    format!("{method} is not supported"),
                ));
            }
            let request_id = uuid::Uuid::new_v4().to_string();
            let schema = params["requestedSchema"].clone();
            let property_order = schema["properties"]
                .as_object()
                .map(|p| p.keys().cloned().collect())
                .unwrap_or_default();
            let answer = shared.wait_elicitation(&request_id);
            shared.emit(Event::Elicitation(ElicitationRequest {
                request_id,
                server,
                message: params["message"].as_str().unwrap_or_default().to_string(),
                url: params["url"].as_str().map(str::to_string),
                schema,
                property_order,
                title: params["title"].as_str().map(str::to_string),
            }));
            let (action, content) = answer.await.unwrap_or((ElicitationAction::Cancel, None));
            let mut result = json!({ "action": action.as_str() });
            if let Some(content) = content {
                result["content"] = content;
            }
            Ok(result)
        })
    })
}

impl Hub {
    /// Connects to every server of the session at once.
    pub async fn connect(
        servers: &[agent_core::McpServer],
        req: &SpawnRequest,
        env: &Arc<Env>,
    ) -> Self {
        let keys = agent_core::unique_keys(servers);
        let connections = servers.iter().zip(keys).map(|(server, key)| {
            let shared = env.shared.clone();
            let tags = req.tags.clone();
            let container = req.container.clone();
            async move {
                let handler = elicitation_handler(shared, server.name.clone());
                let connected = async {
                    let client =
                        Client::connect(server, &tags, container.as_ref(), handler).await?;
                    let listed = client.list_tools().await?;
                    anyhow::Ok((client, listed))
                }
                .await;
                (server, key, connected)
            }
        });
        let mut hub = Hub::default();
        for (server, key, connected) in futures::future::join_all(connections).await {
            match connected {
                Ok((client, listed)) => {
                    let tools = listed
                        .iter()
                        .filter_map(|t| {
                            let original = t["name"].as_str()?.to_string();
                            let name = flat_name(&key, &original);
                            Some(Tool {
                                spec: ir::Tool {
                                    name: name.clone(),
                                    description: t["description"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .to_string(),
                                    schema: match &t["inputSchema"] {
                                        Value::Object(_) => t["inputSchema"].clone(),
                                        _ => json!({"type": "object"}),
                                    },
                                    kind: ir::ToolKind::Function,
                                },
                                name,
                                original,
                            })
                        })
                        .collect();
                    hub.servers.push(Server {
                        key,
                        trusted: server.trusted,
                        timeout: server
                            .tool_timeout_secs
                            .map_or(DEFAULT_TIMEOUT, Duration::from_secs),
                        client,
                        tools,
                    });
                }
                Err(e) => hub.problems.push((server.name.clone(), format!("{e:#}"))),
            }
        }
        hub
    }

    pub fn tools(&self) -> Vec<ir::Tool> {
        self.servers
            .iter()
            .flat_map(|s| s.tools.iter().map(|t| t.spec.clone()))
            .collect()
    }

    fn find(&self, name: &str) -> Option<(&Server, &Tool)> {
        self.servers
            .iter()
            .find_map(|s| s.tools.iter().find(|t| t.name == name).map(|t| (s, t)))
    }

    pub fn handles(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// What each server says about using it, for the system prompt.
    pub fn instructions(&self) -> Vec<(String, String)> {
        self.servers
            .iter()
            .filter_map(|s| {
                let text = s.client.instructions.as_deref()?.trim();
                (!text.is_empty()).then(|| (s.key.clone(), text.to_string()))
            })
            .collect()
    }

    /// The servers that couldn't be used, and why.
    pub fn problems(&self) -> Vec<(String, String)> {
        self.problems.clone()
    }

    /// Calls the tool, asking first unless its server is trusted or the
    /// mode or the user allows it.
    pub async fn call(
        &self,
        ctx: &Arc<Ctx>,
        call: &ir::ToolCall,
        args: Value,
        mode: &str,
        token: &CancelToken,
    ) -> ToolOutput {
        let Some((server, tool)) = self.find(&call.name) else {
            return ToolOutput::error(format!("There is no tool named {}.", call.name));
        };
        let mut args = args;
        if !server.trusted && mode != FULL_ACCESS && !ctx.env.allowed(&call.name) {
            match tools::ask_permission(
                &ctx.env,
                &call.name,
                &call.id,
                args.clone(),
                Some(server.key.clone()),
                token,
            )
            .await
            {
                Ok(updated) => args = updated,
                Err(refused) => return refused,
            }
        }
        let called = tokio::select! {
            r = server.client.call_tool(&tool.original, args, server.timeout) => r,
            () = token.cancelled() => {
                return ToolOutput { interrupt: true, ..ToolOutput::error("Stopped by the user.") };
            }
        };
        match called {
            Ok(result) => {
                let (text, images) = mcp_client::result_content(&result);
                ToolOutput {
                    text: if text.is_empty() && images.is_empty() {
                        "(no output)".into()
                    } else {
                        text
                    },
                    images: images
                        .into_iter()
                        .map(|(media_type, data)| ImageData { media_type, data })
                        .collect(),
                    is_error: result["isError"].as_bool() == Some(true),
                    interrupt: false,
                    ..Default::default()
                }
            }
            Err(e) => ToolOutput::error(format!("The tool failed: {e:#}")),
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        // Stdio servers end with their clients; HTTP sessions end here.
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        for server in std::mem::take(&mut self.servers) {
            runtime.spawn(async move { server.client.close().await });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_tools_as_claude_code_does() {
        assert_eq!(
            flat_name("girard", "list_tickets"),
            "mcp__girard__list_tickets"
        );
        assert_eq!(flat_name("my srv", "a.b"), "mcp__my_srv__a_b");
        assert_eq!(flat_name("k", &"x".repeat(100)).len(), 64);
    }
}
