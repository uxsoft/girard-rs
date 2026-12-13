use agent_core::{
    BackgroundTask, ContentBlock, ContextCategory, ContextKind, ContextSection, ContextUsage,
    ElicitationRequest, Event, ImageData, PermissionRequest, ResultInfo, SlashCommand, ToolResult,
    Usage,
};
use serde_json::Value;

fn s(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// The hunks of a Write over an existing file, from what Claude Code says the
/// tool did.
fn overwrite_patch(done: &Value) -> Option<String> {
    if done["type"] != "update" {
        return None;
    }
    let hunks = done["structuredPatch"].as_array()?;
    if hunks.is_empty() {
        let same = done["originalFile"].is_string() && done["originalFile"] == done["content"];
        return same.then(String::new);
    }
    let mut patch = String::new();
    for hunk in hunks {
        let number = |key: &str| hunk[key].as_u64();
        patch.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            number("oldStart")?,
            number("oldLines")?,
            number("newStart")?,
            number("newLines")?
        ));
        for line in hunk["lines"].as_array()? {
            patch.push_str(line.as_str()?);
            patch.push('\n');
        }
    }
    Some(patch)
}

fn content_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|i| match i["type"].as_str() {
                Some("text") => i["text"].as_str().map(str::to_string),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The base64 images in a `tool_result`'s content.
fn content_images(v: &Value) -> Vec<ImageData> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["type"] == "image" && i["source"]["type"] == "base64")
        .filter_map(|i| {
            Some(ImageData {
                media_type: s(&i["source"]["media_type"])?,
                data: s(&i["source"]["data"])?,
            })
        })
        .collect()
}

/// The `init` message's MCP servers that failed or wait for a sign-in.
/// Claude Code connects once per process and doesn't retry.
fn mcp_problems(servers: &Value) -> Vec<(String, String)> {
    servers
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|server| {
            let why = match server["status"].as_str()? {
                "failed" => "failed to connect",
                "needs-auth" => "needs authentication",
                _ => return None,
            };
            Some((s(&server["name"])?, why.to_string()))
        })
        .collect()
}

/// Outcome of parsing one stdout line.
#[allow(clippy::large_enum_variant)]
pub(crate) enum Parsed {
    Event(Event),
    ControlResponse {
        request_id: String,
        error: Option<String>,
        response: Value,
    },
    /// A control request Girard has no answer for; Claude Code waits for
    /// a reply, so it gets an error.
    UnsupportedRequest {
        request_id: String,
        subtype: String,
    },
    Ignore,
}

/// An allow rule for `tool_name` until the session ends, for a request
/// Claude Code suggests no rule for: the exact command for `Bash`, the
/// whole tool otherwise.
fn session_rule(tool_name: &str, input: &Value) -> Value {
    let mut rule = serde_json::json!({ "toolName": tool_name });
    if tool_name == "Bash"
        && let Some(command) = input["command"].as_str()
    {
        rule["ruleContent"] = command.into();
    }
    serde_json::json!([{
        "type": "addRules",
        "rules": [rule],
        "behavior": "allow",
        "destination": "session",
    }])
}

/// The key of the MCP server whose tool `tool_name` is: as Claude Code
/// reports it, or else from the `mcp__<server>__<tool>` name.
fn mcp_server(reported: &Value, tool_name: &str) -> Option<String> {
    let reported = reported.as_str().or_else(|| reported["name"].as_str());
    if let Some(name) = reported.filter(|n| !n.is_empty()) {
        return Some(name.to_string());
    }
    let (server, _) = tool_name.strip_prefix("mcp__")?.split_once("__")?;
    (!server.is_empty()).then(|| server.to_string())
}

pub(crate) fn parse_line(line: &str) -> Option<Parsed> {
    let v: Value = serde_json::from_str(line).ok()?;
    let parent = s(&v["parent_tool_use_id"]);
    let parsed = match v["type"].as_str()? {
        "system" if v["subtype"] == "init" => {
            // Which CLI a session ran on, for reading its logs.
            tracing::info!(
                version = v["claude_code_version"].as_str().unwrap_or("unknown"),
                "Claude Code initialized"
            );
            Parsed::Event(Event::Init {
                session_id: s(&v["session_id"]).unwrap_or_default(),
                model: s(&v["model"]).unwrap_or_default(),
                cwd: s(&v["cwd"]).unwrap_or_default(),
                // Claude Code reports Manual as "default".
                permission_mode: s(&v["permissionMode"])
                    .map(|m| match crate::PermissionMode::from_cli(&m) {
                        Some(mode) => mode.cli_value().to_string(),
                        None => m,
                    })
                    .unwrap_or_default(),
                tools: v["tools"]
                    .as_array()
                    .map(|t| t.iter().filter_map(s).collect())
                    .unwrap_or_default(),
                mcp_problems: mcp_problems(&v["mcp_servers"]),
            })
        }
        "system" if v["subtype"] == "background_tasks_changed" => {
            Parsed::Event(Event::BackgroundTasks(
                v["tasks"]
                    .as_array()
                    .map(|tasks| {
                        tasks
                            .iter()
                            .filter_map(|t| {
                                Some(BackgroundTask {
                                    id: s(&t["task_id"])?,
                                    kind: s(&t["task_type"]).unwrap_or_default(),
                                    description: s(&t["description"]).unwrap_or_default(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            ))
        }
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
            let mut results: Vec<ToolResult> = v["message"]["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "tool_result")
                .map(|b| ToolResult {
                    tool_use_id: s(&b["tool_use_id"]).unwrap_or_default(),
                    content: content_text(&b["content"]),
                    images: content_images(&b["content"]),
                    is_error: b["is_error"].as_bool().unwrap_or(false),
                    patch: None,
                })
                .collect();
            // It belongs to the message, not to one of its results.
            if let [result] = &mut results[..] {
                result.patch = overwrite_patch(&v["tool_use_result"]);
            }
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
                // Sent once per message, with its final output count.
                Some("message_delta") => match ev["usage"]["output_tokens"].as_u64() {
                    Some(tokens) => Parsed::Event(Event::OutputTokens {
                        parent_tool_use_id: parent,
                        tokens,
                    }),
                    None => Parsed::Ignore,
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
                let tool_name = s(&req["tool_name"]).unwrap_or_default();
                let suggestions = match &req["permission_suggestions"] {
                    Value::Array(a) if !a.is_empty() => req["permission_suggestions"].clone(),
                    _ => session_rule(&tool_name, &req["input"]),
                };
                Parsed::Event(Event::PermissionRequest(PermissionRequest {
                    request_id: s(&v["request_id"]).unwrap_or_default(),
                    mcp_server: mcp_server(&req["mcp_server"], &tool_name),
                    tool_name,
                    tool_use_id: s(&req["tool_use_id"]),
                    input: req["input"].clone(),
                    decision_reason: s(&req["decision_reason"]),
                    blocked_path: s(&req["blocked_path"]),
                    permission_suggestions: suggestions,
                }))
            } else if req["subtype"] == "elicitation" {
                Parsed::Event(Event::Elicitation(ElicitationRequest {
                    request_id: s(&v["request_id"]).unwrap_or_default(),
                    server: s(&req["mcp_server_name"]).unwrap_or_default(),
                    message: s(&req["message"]).unwrap_or_default(),
                    url: (req["mode"] == "url").then(|| s(&req["url"])).flatten(),
                    schema: req["requested_schema"].clone(),
                    property_order: req["property_order"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|k| k.as_str().map(str::to_string))
                        .collect(),
                    title: s(&req["title"]),
                }))
            } else {
                Parsed::UnsupportedRequest {
                    request_id: s(&v["request_id"]).unwrap_or_default(),
                    subtype: s(&req["subtype"]).unwrap_or_default(),
                }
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
                response: r["response"].clone(),
            }
        }
        _ => Parsed::Ignore,
    };
    Some(parsed)
}

/// Labelled token counts from a list, largest first, skipping empty rows.
fn token_rows(
    items: &Value,
    label: impl Fn(&Value) -> Option<String>,
    tokens: impl Fn(&Value) -> u64,
) -> Vec<(String, u64)> {
    let mut rows: Vec<(String, u64)> = items
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| Some((label(i)?, tokens(i))))
        .filter(|(_, t)| *t > 0)
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.1));
    rows
}

/// Maps Claude Code's `get_context_usage` response (what `/context` shows).
pub(crate) fn context_usage(v: &Value) -> Option<ContextUsage> {
    let n = |v: &Value| v.as_u64().unwrap_or(0);
    let categories = v["categories"]
        .as_array()?
        .iter()
        .filter_map(|c| {
            let name = s(&c["name"])?;
            let kind = match c["kind"].as_str() {
                Some("used") => ContextKind::Used,
                Some("free") => ContextKind::Free,
                Some("buffer") => ContextKind::Buffer,
                Some("deferred") => ContextKind::Deferred,
                _ if c["isDeferred"].as_bool() == Some(true) => ContextKind::Deferred,
                _ if name == "Free space" => ContextKind::Free,
                _ => ContextKind::Used,
            };
            Some(ContextCategory {
                name,
                tokens: n(&c["tokens"]),
                kind,
            })
        })
        .collect();
    let plain = |i: &Value| n(&i["tokens"]);
    let sections = [
        (
            "MCP tools",
            token_rows(
                &v["mcpTools"],
                |i| Some(format!("{} · {}", s(&i["serverName"])?, s(&i["name"])?)),
                plain,
            ),
        ),
        (
            "Memory files",
            token_rows(&v["memoryFiles"], |i| s(&i["path"]), plain),
        ),
        (
            "Tools",
            token_rows(
                &v["messageBreakdown"]["toolCallsByType"],
                |i| s(&i["name"]),
                |i| n(&i["callTokens"]) + n(&i["resultTokens"]),
            ),
        ),
        (
            "Skills",
            token_rows(&v["skills"]["skillFrontmatter"], |i| s(&i["name"]), plain),
        ),
        (
            "Agents",
            token_rows(&v["agents"], |i| s(&i["agentType"]), plain),
        ),
    ]
    .into_iter()
    .filter(|(_, rows)| !rows.is_empty())
    .map(|(title, rows)| ContextSection {
        title: title.into(),
        rows,
    })
    .collect();
    Some(ContextUsage {
        used: v["totalTokens"].as_u64()?,
        limit: v["maxTokens"].as_u64().filter(|&m| m > 0),
        model: s(&v["model"]).filter(|m| !m.is_empty()),
        categories,
        sections,
    })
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
    fn unknown_control_requests_need_a_reply() {
        let Some(Parsed::UnsupportedRequest {
            request_id,
            subtype,
        }) = parse_line(
            r#"{"type":"control_request","request_id":"r5","request":{"subtype":"hook_callback","callback_id":"x"}}"#,
        )
        else {
            panic!("expected an unsupported request");
        };
        assert_eq!(
            (request_id.as_str(), subtype.as_str()),
            ("r5", "hook_callback")
        );
    }

    #[test]
    fn parses_message_output_tokens() {
        let e = event(
            r#"{"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":42}}}"#,
        );
        assert_eq!(
            e,
            Event::OutputTokens {
                parent_tool_use_id: None,
                tokens: 42
            }
        );
        assert!(matches!(
            parse_line(r#"{"type":"stream_event","event":{"type":"message_delta","delta":{}}}"#),
            Some(Parsed::Ignore)
        ));
    }

    #[test]
    fn parses_mcp_elicitations() {
        let e = event(
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"elicitation","mcp_server_name":"jira","message":"Pick a project","mode":"form","requested_schema":{"type":"object","properties":{"key":{"type":"string"}}},"property_order":["key"],"title":"Jira"}}"#,
        );
        assert_eq!(
            e,
            Event::Elicitation(ElicitationRequest {
                request_id: "r1".into(),
                server: "jira".into(),
                message: "Pick a project".into(),
                url: None,
                schema: serde_json::json!({"type":"object","properties":{"key":{"type":"string"}}}),
                property_order: vec!["key".into()],
                title: Some("Jira".into()),
            })
        );
        let Event::Elicitation(url) = event(
            r#"{"type":"control_request","request_id":"r2","request":{"subtype":"elicitation","mcp_server_name":"gh","message":"Sign in","mode":"url","url":"https://example.com/auth"}}"#,
        ) else {
            panic!("expected an elicitation");
        };
        assert_eq!(url.url.as_deref(), Some("https://example.com/auth"));
        assert!(url.property_order.is_empty());
        // Status messages keep reaching the session as they are.
        assert!(matches!(
            event(r#"{"type":"system","subtype":"api_retry","attempt":1}"#),
            Event::System { subtype, .. } if subtype == "api_retry"
        ));
    }

    #[test]
    fn parses_the_background_tasks() {
        assert_eq!(
            event(
                r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b008","run_id":"r","task_type":"local_bash","description":"Wait 8 seconds"},{"run_id":"no id"}]}"#
            ),
            Event::BackgroundTasks(vec![BackgroundTask {
                id: "b008".into(),
                kind: "local_bash".into(),
                description: "Wait 8 seconds".into(),
            }])
        );
        assert_eq!(
            event(r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#),
            Event::BackgroundTasks(Vec::new())
        );
    }

    #[test]
    fn reports_manual_mode_by_its_id() {
        let mode = |reported: &str| {
            let line =
                format!(r#"{{"type":"system","subtype":"init","permissionMode":"{reported}"}}"#);
            let Event::Init {
                permission_mode, ..
            } = event(&line)
            else {
                panic!("expected Init");
            };
            permission_mode
        };
        assert_eq!(mode("default"), "manual");
        assert_eq!(mode("acceptEdits"), "acceptEdits");
        assert_eq!(mode("bypassPermissions"), "bypassPermissions");
    }

    #[test]
    fn reports_unusable_mcp_servers_from_init() {
        let e = event(
            r#"{"type":"system","subtype":"init","session_id":"s","mcp_servers":[{"name":"a","status":"connected"},{"name":"b","status":"failed"},{"name":"c","status":"needs-auth"},{"name":"d","status":"pending"}]}"#,
        );
        let Event::Init { mcp_problems, .. } = e else {
            panic!("expected Init");
        };
        assert_eq!(
            mcp_problems,
            [
                ("b".to_string(), "failed to connect".to_string()),
                ("c".to_string(), "needs authentication".to_string())
            ]
        );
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
        assert_eq!(p.mcp_server, None);
        // Claude Code suggested nothing: always allow is this tool, for the session.
        assert_eq!(
            p.permission_suggestions,
            serde_json::json!([{"type":"addRules","rules":[{"toolName":"Write"}],"behavior":"allow","destination":"session"}])
        );
    }

    #[test]
    fn permission_request_rules_and_mcp_server() {
        let e = event(
            r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls -la"},"permission_suggestions":[]}}"#,
        );
        let Event::PermissionRequest(p) = e else {
            panic!()
        };
        assert_eq!(
            p.permission_suggestions[0]["rules"],
            serde_json::json!([{"toolName":"Bash","ruleContent":"ls -la"}])
        );

        let suggested = r#"[{"type":"addRules","rules":[{"toolName":"mcp__jira__search"}],"behavior":"allow","destination":"localSettings"}]"#;
        let e = event(&format!(
            r#"{{"type":"control_request","request_id":"r2","request":{{"subtype":"can_use_tool","tool_name":"mcp__jira__search","input":{{}},"permission_suggestions":{suggested}}}}}"#
        ));
        let Event::PermissionRequest(p) = e else {
            panic!()
        };
        assert_eq!(p.mcp_server.as_deref(), Some("jira"));
        let suggested: Value = serde_json::from_str(suggested).unwrap();
        assert_eq!(p.permission_suggestions, suggested);

        let e = event(
            r#"{"type":"control_request","request_id":"r3","request":{"subtype":"can_use_tool","tool_name":"mcp__a__b__c","mcp_server":"a__b","input":{}}}"#,
        );
        let Event::PermissionRequest(p) = e else {
            panic!()
        };
        assert_eq!(p.mcp_server.as_deref(), Some("a__b"));
    }

    #[test]
    fn parses_commands_and_reset() {
        let e = event(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"girard_1","response":{"commands":[{"name":"compact","description":"Clear history but keep a summary","argumentHint":"<instructions>"},{"name":"clear","description":"Clear conversation"}],"pid":1}}}"#,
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
            parse_line(
                r#"{"type":"control_response","response":{"subtype":"success","request_id":"girard_2","response":{}}}"#
            ),
            Some(Parsed::ControlResponse { error: None, .. })
        ));
    }

    #[test]
    fn parses_context_usage() {
        let Some(Parsed::ControlResponse { response, .. }) = parse_line(
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"girard_3","response":{"categories":[{"name":"System prompt","tokens":3000,"color":"promptBorder"},{"name":"MCP tools","tokens":900,"color":"x","isDeferred":true},{"name":"Messages","tokens":12000,"color":"y","kind":"used"},{"name":"Autocompact buffer","tokens":33000,"color":"z","kind":"buffer"},{"name":"Free space","tokens":152000,"color":"w"}],"totalTokens":15000,"maxTokens":200000,"percentage":7.5,"model":"claude-opus-5-5","memoryFiles":[{"path":"CLAUDE.md","type":"Project","tokens":400}],"mcpTools":[{"name":"click","serverName":"browser","tokens":120},{"name":"open","serverName":"browser","tokens":300}],"agents":[],"messageBreakdown":{"toolCallTokens":1,"toolResultTokens":2,"attachmentTokens":0,"assistantMessageTokens":0,"userMessageTokens":0,"toolCallsByType":[{"name":"Read","callTokens":50,"resultTokens":4000}]}}}}"#,
        ) else {
            panic!()
        };
        let u = context_usage(&response).unwrap();
        assert_eq!((u.used, u.limit), (15_000, Some(200_000)));
        assert_eq!(u.model.as_deref(), Some("claude-opus-5-5"));
        let kinds: Vec<_> = u.categories.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            [
                ContextKind::Used,
                ContextKind::Deferred,
                ContextKind::Used,
                ContextKind::Buffer,
                ContextKind::Free
            ]
        );
        let titles: Vec<_> = u.sections.iter().map(|s| s.title.as_str()).collect();
        assert_eq!(titles, ["MCP tools", "Memory files", "Tools"]);
        assert_eq!(u.sections[0].rows[0], ("browser · open".into(), 300));
        assert_eq!(u.sections[2].rows[0], ("Read".into(), 4050));
        assert!(context_usage(&serde_json::json!({})).is_none());
    }

    #[test]
    fn keeps_tool_result_images() {
        let e = event(
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"shot"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBO"}}]}]}}"#,
        );
        let Event::ToolResults { results, .. } = e else {
            panic!()
        };
        assert_eq!(results[0].content, "shot");
        assert_eq!(
            results[0].images,
            vec![ImageData {
                media_type: "image/png".into(),
                data: "iVBO".into(),
            }]
        );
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

    /// What Claude Code 2.1 says a Write did, beside the result.
    #[test]
    fn a_write_over_a_file_keeps_its_hunks() {
        let patch = |done: &str| {
            let line = format!(
                r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"t1","content":"ok"}}]}},"tool_use_result":{done}}}"#
            );
            let Event::ToolResults { mut results, .. } = event(&line) else {
                panic!()
            };
            results.remove(0).patch
        };
        assert_eq!(
            patch(
                r#"{"type":"update","filePath":"/a","content":"one\n+two\n","structuredPatch":[{"oldStart":1,"oldLines":2,"newStart":1,"newLines":2,"lines":[" one","-2","+two"]}],"originalFile":"one\n2\n"}"#
            )
            .as_deref(),
            Some("@@ -1,2 +1,2 @@\n one\n-2\n+two\n")
        );
        assert_eq!(
            patch(r#"{"type":"update","content":"x","structuredPatch":[],"originalFile":"x"}"#)
                .as_deref(),
            Some("")
        );
        for other in [
            r#"{"type":"create","content":"x","structuredPatch":[],"originalFile":null}"#,
            r#"{"type":"update","content":"x","structuredPatch":[],"originalFile":null}"#,
            r#"{"filePath":"/a","oldString":"a","newString":"b","structuredPatch":[]}"#,
            r#""Error: refused""#,
            "null",
        ] {
            assert_eq!(patch(other), None, "{other}");
        }
    }
}
