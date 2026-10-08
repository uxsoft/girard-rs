use super::*;

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p["text"].as_str().or_else(|| p.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        Value::Object(o) => o
            .get("content")
            .map(text_of)
            .or_else(|| o.get("text").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| v.to_string()),
        other => other.to_string(),
    }
}

fn push_tool_call(messages: &mut Vec<Value>, id: &Value, name: &str, arguments: String) {
    let call = json!({
        "id": id,
        "type": "function",
        "function": {"name": name, "arguments": arguments},
    });
    if let Some(last) = messages.last_mut()
        && last["role"] == "assistant"
    {
        match last["tool_calls"].as_array_mut() {
            Some(calls) => calls.push(call),
            None => last["tool_calls"] = json!([call]),
        }
        return;
    }
    messages.push(json!({"role": "assistant", "content": null, "tool_calls": [call]}));
}

fn message_to_chat(item: &Value) -> Option<Value> {
    let role = match item["role"].as_str() {
        Some("developer" | "system") => "system",
        Some("assistant") => "assistant",
        _ => "user",
    };
    let content = match &item["content"] {
        Value::String(s) => Value::String(s.clone()),
        Value::Array(parts) if role == "user" => {
            let parts: Vec<Value> = parts
                .iter()
                .filter_map(|p| match p["type"].as_str() {
                    Some("input_text" | "output_text" | "text") => {
                        Some(json!({"type": "text", "text": p["text"]}))
                    }
                    Some("input_image") => {
                        let url = p["image_url"]
                            .as_str()
                            .or_else(|| p["image_url"]["url"].as_str())?;
                        Some(json!({"type": "image_url", "image_url": {"url": url}}))
                    }
                    _ => None,
                })
                .collect();
            if parts.is_empty() {
                return None;
            }
            if parts.iter().all(|p| p["type"] == "text") {
                Value::String(text_of(&Value::Array(parts)))
            } else {
                Value::Array(parts)
            }
        }
        other => {
            let text = text_of(other);
            if text.is_empty() {
                return None;
            }
            Value::String(text)
        }
    };
    Some(json!({"role": role, "content": content}))
}

fn tool_to_chat(tool: &Value, ctx: &mut ChatContext) -> Option<Value> {
    let name = tool["name"].as_str();
    let (name, description, parameters) = match tool["type"].as_str()? {
        "function" => (
            name?.to_string(),
            tool["description"].as_str().unwrap_or_default().to_string(),
            if tool["parameters"].is_object() {
                tool["parameters"].clone()
            } else {
                json!({"type": "object", "properties": {}})
            },
        ),
        "custom" => {
            let name = name?.to_string();
            ctx.custom_tools.insert(name.clone());
            let mut description = tool["description"].as_str().unwrap_or_default().to_string();
            let format = &tool["format"];
            if let Some(definition) = format["definition"].as_str() {
                description.push_str(&format!(
                    "\n\nThe `input` argument is raw text following this {} grammar:\n{definition}",
                    format["syntax"].as_str().unwrap_or("")
                ));
            }
            (
                name,
                description,
                json!({
                    "type": "object",
                    "properties": {"input": {"type": "string", "description": "The raw tool input."}},
                    "required": ["input"],
                }),
            )
        }
        "local_shell" => {
            ctx.local_shell = true;
            (
                LOCAL_SHELL.to_string(),
                "Runs a shell command and returns its output.".to_string(),
                json!({
                    "type": "object",
                    "properties": {
                        "command": {"type": "array", "items": {"type": "string"}},
                        "workdir": {"type": "string"},
                        "timeout_ms": {"type": "number"},
                    },
                    "required": ["command"],
                }),
            )
        }
        _ => return None,
    };
    Some(json!({"type": "function", "function": {
        "name": name, "description": description, "parameters": parameters,
    }}))
}

/// Translates a Responses request into a Chat Completions request.
pub fn request_to_chat(req: &Value) -> (Value, ChatContext) {
    let mut ctx = ChatContext::default();
    let mut messages = Vec::new();
    if let Some(instructions) = req["instructions"].as_str()
        && !instructions.is_empty()
    {
        messages.push(json!({"role": "system", "content": instructions}));
    }
    match &req["input"] {
        Value::String(s) => messages.push(json!({"role": "user", "content": s})),
        Value::Array(items) => {
            for item in items {
                let kind = item["type"]
                    .as_str()
                    .unwrap_or(if item["role"].is_string() {
                        "message"
                    } else {
                        ""
                    });
                match kind {
                    "message" => messages.extend(message_to_chat(item)),
                    "function_call" => push_tool_call(
                        &mut messages,
                        &item["call_id"],
                        item["name"].as_str().unwrap_or_default(),
                        item["arguments"].as_str().unwrap_or("{}").to_string(),
                    ),
                    "custom_tool_call" => push_tool_call(
                        &mut messages,
                        &item["call_id"],
                        item["name"].as_str().unwrap_or_default(),
                        json!({"input": item["input"]}).to_string(),
                    ),
                    "local_shell_call" => {
                        let action = &item["action"];
                        let id = if item["call_id"].is_string() {
                            &item["call_id"]
                        } else {
                            &item["id"]
                        };
                        push_tool_call(
                            &mut messages,
                            id,
                            LOCAL_SHELL,
                            json!({
                                "command": action["command"],
                                "workdir": action["working_directory"],
                                "timeout_ms": action["timeout_ms"],
                            })
                            .to_string(),
                        )
                    }
                    "function_call_output"
                    | "custom_tool_call_output"
                    | "local_shell_call_output" => messages.push(json!({
                        "role": "tool",
                        "tool_call_id": item["call_id"],
                        "content": text_of(&item["output"]),
                    })),
                    _ => {}
                }
            }
        }
        _ => {}
    }

    let mut out = Map::new();
    if let Some(effort) = req["reasoning"]["effort"].as_str() {
        out.insert("reasoning_effort".into(), Value::String(effort.into()));
    }
    out.insert("model".into(), req["model"].clone());
    out.insert("messages".into(), Value::Array(messages));
    for (from, to) in [
        ("max_output_tokens", "max_tokens"),
        ("temperature", "temperature"),
        ("top_p", "top_p"),
        ("parallel_tool_calls", "parallel_tool_calls"),
        ("stream", "stream"),
    ] {
        if !req[from].is_null() {
            out.insert(to.into(), req[from].clone());
        }
    }
    if req["stream"].as_bool() == Some(true) {
        out.insert("stream_options".into(), json!({"include_usage": true}));
    }
    let tools: Vec<Value> = req["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| tool_to_chat(t, &mut ctx))
        .collect();
    if !tools.is_empty() {
        out.insert("tools".into(), Value::Array(tools));
        match &req["tool_choice"] {
            Value::String(s) if matches!(s.as_str(), "auto" | "required" | "none") => {
                out.insert("tool_choice".into(), json!(s));
            }
            Value::Object(o) if o.get("name").is_some_and(Value::is_string) => {
                out.insert(
                    "tool_choice".into(),
                    json!({"type": "function", "function": {"name": o["name"]}}),
                );
            }
            _ => {}
        }
    } else {
        out.remove("parallel_tool_calls");
    }
    (Value::Object(out), ctx)
}
