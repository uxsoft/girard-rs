use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ContentBlock {
    Text(String),
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_use_id: String,
    pub content: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_input_tokens: u64,
    pub cache_creation_input_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultInfo {
    pub subtype: String,
    pub is_error: bool,
    pub result: Option<String>,
    pub duration_ms: u64,
    pub num_turns: u64,
    pub usage: Usage,
}

/// A slash command Claude Code accepts in this session (built-in, skill or
/// user/project command), as reported in its `initialize` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommand {
    pub name: String,
    pub description: String,
    pub argument_hint: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: String,
    pub tool_name: String,
    pub tool_use_id: Option<String>,
    pub input: Value,
    pub decision_reason: Option<String>,
    pub blocked_path: Option<String>,
    /// Rules the CLI suggests persisting when the user picks "always allow".
    pub permission_suggestions: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Init {
        session_id: String,
        model: String,
        cwd: String,
        permission_mode: String,
        tools: Vec<String>,
    },
    /// A complete assistant message (or one content block of it).
    Assistant {
        message_id: Option<String>,
        parent_tool_use_id: Option<String>,
        content: Vec<ContentBlock>,
    },
    /// Tool results fed back to the model.
    ToolResults {
        parent_tool_use_id: Option<String>,
        results: Vec<ToolResult>,
    },
    /// Streaming partial text for the in-flight assistant message.
    TextDelta {
        parent_tool_use_id: Option<String>,
        text: String,
    },
    ThinkingDelta {
        parent_tool_use_id: Option<String>,
        text: String,
    },
    /// Model began a new streamed message.
    MessageStart {
        parent_tool_use_id: Option<String>,
    },
    PermissionRequest(PermissionRequest),
    PermissionCancelled {
        request_id: String,
    },
    /// Claude Code rejected a control request (e.g. an unavailable mode).
    ControlError {
        error: String,
    },
    /// The slash commands available in this session.
    Commands(Vec<SlashCommand>),
    /// The conversation was cleared (`/clear`); a new `Init` follows.
    ConversationReset,
    Result(ResultInfo),
    /// Any other `system` message (status, compaction, hooks...).
    System {
        subtype: String,
        raw: Value,
    },
    Stderr(String),
    Exited {
        code: Option<i32>,
    },
}

fn s(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| match i["type"].as_str() {
                Some("text") => i["text"].as_str().map(str::to_string),
                Some("image") => Some("[image]".to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Outcome of parsing one stdout line.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Parsed {
    Event(Event),
    ControlResponse {
        request_id: String,
        error: Option<String>,
    },
    Ignore,
}

pub(crate) fn parse_line(line: &str) -> Option<Parsed> {
    let v: Value = serde_json::from_str(line).ok()?;
    let parent = s(&v["parent_tool_use_id"]);
    let parsed = match v["type"].as_str()? {
        "system" if v["subtype"] == "init" => Parsed::Event(Event::Init {
            session_id: s(&v["session_id"]).unwrap_or_default(),
            model: s(&v["model"]).unwrap_or_default(),
            cwd: s(&v["cwd"]).unwrap_or_default(),
            permission_mode: s(&v["permissionMode"]).unwrap_or_default(),
            tools: v["tools"]
                .as_array()
                .map(|t| t.iter().filter_map(s).collect())
                .unwrap_or_default(),
        }),
        "system" => Parsed::Event(Event::System {
            subtype: s(&v["subtype"]).unwrap_or_default(),
            raw: v,
        }),
        "assistant" => {
            let msg = &v["message"];
            let content = msg["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| match b["type"].as_str()? {
                    "text" => Some(ContentBlock::Text(s(&b["text"])?)),
                    "thinking" => Some(ContentBlock::Thinking(
                        s(&b["thinking"]).unwrap_or_default(),
                    )),
                    "tool_use" | "server_tool_use" => Some(ContentBlock::ToolUse {
                        id: s(&b["id"]).unwrap_or_default(),
                        name: s(&b["name"]).unwrap_or_default(),
                        input: b["input"].clone(),
                    }),
                    _ => None,
                })
                .collect();
            Parsed::Event(Event::Assistant {
                message_id: s(&msg["id"]),
                parent_tool_use_id: parent,
                content,
            })
        }
        "user" => {
            let results: Vec<ToolResult> = v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "tool_result")
                .map(|b| ToolResult {
                    tool_use_id: s(&b["tool_use_id"]).unwrap_or_default(),
                    content: content_text(&b["content"]),
                    is_error: b["is_error"].as_bool().unwrap_or(false),
                })
                .collect();
            if results.is_empty() {
                Parsed::Ignore
            } else {
                Parsed::Event(Event::ToolResults {
                    parent_tool_use_id: parent,
                    results,
                })
            }
        }
        "stream_event" => {
            let ev = &v["event"];
            match ev["type"].as_str() {
                Some("message_start") => Parsed::Event(Event::MessageStart {
                    parent_tool_use_id: parent,
                }),
                Some("content_block_delta") => match ev["delta"]["type"].as_str() {
                    Some("text_delta") => Parsed::Event(Event::TextDelta {
                        parent_tool_use_id: parent,
                        text: s(&ev["delta"]["text"]).unwrap_or_default(),
                    }),
                    Some("thinking_delta") => Parsed::Event(Event::ThinkingDelta {
                        parent_tool_use_id: parent,
                        text: s(&ev["delta"]["thinking"]).unwrap_or_default(),
                    }),
                    _ => Parsed::Ignore,
                },
                _ => Parsed::Ignore,
            }
        }
        "result" => {
            let u = &v["usage"];
            Parsed::Event(Event::Result(ResultInfo {
                subtype: s(&v["subtype"]).unwrap_or_default(),
                is_error: v["is_error"].as_bool().unwrap_or(false),
                result: s(&v["result"]),
                duration_ms: v["duration_ms"].as_u64().unwrap_or(0),
                num_turns: v["num_turns"].as_u64().unwrap_or(0),
                usage: Usage {
                    input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                    output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                    cache_read_input_tokens: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                    cache_creation_input_tokens: u["cache_creation_input_tokens"]
                        .as_u64()
                        .unwrap_or(0),
                },
            }))
        }
        "control_request" => {
            let req = &v["request"];
            if req["subtype"] == "can_use_tool" {
                Parsed::Event(Event::PermissionRequest(PermissionRequest {
                    request_id: s(&v["request_id"]).unwrap_or_default(),
                    tool_name: s(&req["tool_name"]).unwrap_or_default(),
                    tool_use_id: s(&req["tool_use_id"]),
                    input: req["input"].clone(),
                    decision_reason: s(&req["decision_reason"]),
                    blocked_path: s(&req["blocked_path"]),
                    permission_suggestions: req["permission_suggestions"].clone(),
                }))
            } else {
                tracing::debug!("unhandled control_request: {req}");
                Parsed::Ignore
            }
        }
        "control_cancel_request" => Parsed::Event(Event::PermissionCancelled {
            request_id: s(&v["request_id"]).unwrap_or_default(),
        }),
        "conversation_reset" => Parsed::Event(Event::ConversationReset),
        "control_response" => {
            let r = &v["response"];
            if let Some(commands) = r["response"]["commands"].as_array()
                && r["subtype"] != "error"
            {
                return Some(Parsed::Event(Event::Commands(
                    commands
                        .iter()
                        .filter_map(|c| {
                            Some(SlashCommand {
                                name: s(&c["name"])?,
                                description: s(&c["description"]).unwrap_or_default(),
                                argument_hint: s(&c["argumentHint"]).unwrap_or_default(),
                            })
                        })
                        .collect(),
                )));
            }
            Parsed::ControlResponse {
                request_id: s(&r["request_id"]).unwrap_or_default(),
                error: if r["subtype"] == "error" {
                    s(&r["error"])
                } else {
                    None
                },
            }
        }
        _ => Parsed::Ignore,
    };
    Some(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(line: &str) -> Event {
        match parse_line(line) {
            Some(Parsed::Event(e)) => e,
            _ => panic!("no event for {line}"),
        }
    }

    #[test]
    fn parses_assistant_tool_use() {
        let e = event(
            r#"{"type":"assistant","parent_tool_use_id":null,"message":{"id":"m1","content":[{"type":"text","text":"hi"},{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}"#,
        );
        let Event::Assistant {
            content,
            message_id,
            ..
        } = e
        else {
            panic!()
        };
        assert_eq!(message_id.as_deref(), Some("m1"));
        assert_eq!(content[0], ContentBlock::Text("hi".into()));
        assert!(matches!(&content[1], ContentBlock::ToolUse { name, .. } if name == "Bash"));
    }

    #[test]
    fn parses_permission_request() {
        let e = event(
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"/a"},"tool_use_id":"t9"}}"#,
        );
        let Event::PermissionRequest(p) = e else {
            panic!()
        };
        assert_eq!(p.request_id, "r1");
        assert_eq!(p.tool_name, "Write");
        assert_eq!(p.tool_use_id.as_deref(), Some("t9"));
    }

    #[test]
    fn parses_commands_and_reset() {
        let e = event(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"zp_1","response":{"commands":[{"name":"compact","description":"Clear history but keep a summary","argumentHint":"<instructions>"},{"name":"clear","description":"Clear conversation"}],"pid":1}}}"#,
        );
        let Event::Commands(cmds) = e else { panic!() };
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "compact");
        assert_eq!(cmds[0].argument_hint, "<instructions>");
        assert_eq!(cmds[1].argument_hint, "");
        assert_eq!(
            event(r#"{"type":"conversation_reset","new_conversation_id":"c2","trigger":"clear"}"#),
            Event::ConversationReset
        );
        assert!(matches!(
            parse_line(r#"{"type":"control_response","response":{"subtype":"success","request_id":"zp_2","response":{}}}"#),
            Some(Parsed::ControlResponse { error: None, .. })
        ));
    }

    #[test]
    fn parses_tool_results_and_deltas() {
        let e = event(
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"out"}],"is_error":false}]}}"#,
        );
        let Event::ToolResults { results, .. } = e else {
            panic!()
        };
        assert_eq!(results[0].content, "out");
        let e = event(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}}"#,
        );
        assert_eq!(
            e,
            Event::TextDelta {
                parent_tool_use_id: None,
                text: "Hel".into()
            }
        );
    }
}
