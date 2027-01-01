use super::*;

pub(super) fn repair_openai_with_effort(req: &mut Value, message: &str, explicit: bool) -> bool {
    let mut candidate = req.clone();
    if !repair_openai_request(&mut candidate, message) {
        return false;
    }
    if explicit
        && (candidate["reasoning"]["effort"] != req["reasoning"]["effort"]
            || candidate["reasoning_effort"] != req["reasoning_effort"])
    {
        return false;
    }
    *req = candidate;
    true
}

/// Drops the parameter an OpenAI-style 400 complains about. Returns false when
/// the error isn't about an unsupported parameter.
pub(crate) fn repair_openai_request(req: &mut Value, message: &str) -> bool {
    if let Some(path) = message.strip_suffix(": Extra inputs are not permitted") {
        let path: Vec<&str> = path.trim().split('.').collect();
        return remove_path(req, &path);
    }
    let lower = message.to_ascii_lowercase();
    // Ollama refuses reasoning for a model that doesn't think, in its own
    // words: `"qwen2.5-coder:7b" does not support thinking`.
    if lower.contains("does not support thinking") {
        let effort = remove_path(req, &["reasoning_effort"]);
        let reasoning = remove_path(req, &["reasoning"]);
        let think = remove_path(req, &["think"]);
        return effort || reasoning || think;
    }
    // xAI, which names the parameter its own way: `Model grok-build-0.1 does
    // not support parameter reasoningEffort.`
    if let Some((_, name)) = message.split_once("does not support parameter ") {
        let name = name.split_whitespace().next().unwrap_or_default();
        let name = snake_case(name.trim_matches(|c: char| !c.is_ascii_alphanumeric()));
        let nested = name == "reasoning_effort" && remove_path(req, &["reasoning", "effort"]);
        return remove_path(req, &[&name]) || nested;
    }
    // Some upstreams (Copilot) don't run OpenAI's server-side search tool.
    if lower.contains("web search tool is not supported") {
        let Some(tools) = req["tools"].as_array_mut() else {
            return false;
        };
        let before = tools.len();
        tools.retain(|t| {
            !t["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("web_search"))
        });
        return tools.len() != before;
    }
    let about_param = [
        "unsupported parameter",
        "unknown parameter",
        "unrecognized request argument",
        "not supported",
    ]
    .iter()
    .any(|p| lower.contains(p));
    if !about_param {
        return false;
    }
    let Some(name) = quoted(message) else {
        return false;
    };
    let path: Vec<&str> = name.split('.').collect();
    remove_path(req, &path)
}

/// `reasoningEffort` → `reasoning_effort`.
fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// The first `'...'`, `"..."` or `` `...` `` quoted word in `s`.
pub(super) fn quoted(s: &str) -> Option<&str> {
    let start = s.find(['\'', '"', '`'])?;
    let q = s[start..].chars().next()?;
    let rest = &s[start + 1..];
    let end = rest.find(q)?;
    Some(&rest[..end]).filter(|n| !n.is_empty() && !n.contains(' '))
}

pub(crate) fn sanitize_messages_request(req: &mut Value) {
    let Some(obj) = req.as_object_mut() else {
        return;
    };
    // "disabled" is the API default; newer models reject it explicitly.
    if obj.get("thinking").and_then(|t| t["type"].as_str()) == Some("disabled") {
        obj.remove("thinking");
    }
}

/// Adjusts `req` according to an upstream 400 `message`. Returns false when the
/// error isn't one we know how to fix.
pub(super) fn repair_with_effort(req: &mut Value, message: &str, explicit: bool) -> bool {
    let mut candidate = req.clone();
    if !repair_messages_request(&mut candidate, message) {
        return false;
    }
    if explicit && candidate["output_config"]["effort"] != req["output_config"]["effort"] {
        return false;
    }
    *req = candidate;
    true
}

pub(crate) fn repair_messages_request(req: &mut Value, message: &str) -> bool {
    if let Some(path) = message.strip_suffix(": Extra inputs are not permitted") {
        let path: Vec<&str> = path.trim().split('.').collect();
        return remove_path(req, &path);
    }
    if message.contains("does not support reasoning effort") {
        let removed = remove_path(req, &["output_config", "effort"]);
        if req["output_config"]
            .as_object()
            .is_some_and(|o| o.is_empty())
        {
            req.as_object_mut().map(|o| o.remove("output_config"));
        }
        return removed;
    }
    if message.contains("strategy requires `thinking`") {
        let Some(strategy) = message.split('`').nth(1) else {
            return false;
        };
        let Some(edits) = req["context_management"]["edits"].as_array_mut() else {
            return false;
        };
        let before = edits.len();
        edits.retain(|e| e["type"] != strategy);
        let removed = edits.len() != before;
        if edits.is_empty() {
            req.as_object_mut().map(|o| o.remove("context_management"));
        }
        return removed;
    }
    if message.contains("role 'system' is not supported") {
        return hoist_system_messages(req);
    }
    if message.contains("adaptive thinking is not supported") {
        return req
            .as_object_mut()
            .and_then(|o| o.remove("thinking"))
            .is_some();
    }
    if message.contains("thinking") {
        let replacement = if message.contains("\"between_tools\"") {
            json!({ "type": "between_tools" })
        } else if message.contains("adaptive") {
            json!({ "type": "adaptive" })
        } else {
            return req
                .as_object_mut()
                .and_then(|o| o.remove("thinking"))
                .is_some();
        };
        if req.get("thinking") == Some(&replacement) {
            return false;
        }
        req["thinking"] = replacement;
        return true;
    }
    false
}

/// Moves `role: "system"` entries out of `messages` into the top-level `system`.
pub(super) fn hoist_system_messages(req: &mut Value) -> bool {
    let Some(messages) = req["messages"].as_array_mut() else {
        return false;
    };
    let mut blocks = Vec::new();
    messages.retain(|m| {
        if m["role"] != "system" {
            return true;
        }
        match &m["content"] {
            Value::String(t) => blocks.push(json!({"type": "text", "text": t})),
            Value::Array(parts) => blocks.extend(parts.iter().cloned()),
            _ => {}
        }
        false
    });
    if blocks.is_empty() {
        return false;
    }
    let mut system = match req.get("system") {
        Some(Value::String(t)) => vec![json!({"type": "text", "text": t})],
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    system.extend(blocks);
    req["system"] = Value::Array(system);
    true
}

/// Removes `path` from every element (not just the first match).
pub(super) fn remove_from_all(items: &mut [Value], path: &[&str]) -> bool {
    let mut removed = false;
    for x in items {
        removed |= remove_path(x, path);
    }
    removed
}

pub(super) fn remove_path(v: &mut Value, path: &[&str]) -> bool {
    match path {
        [] => false,
        [last] => match v {
            Value::Object(o) => o.remove(*last).is_some(),
            Value::Array(a) => remove_from_all(a, path),
            _ => false,
        },
        [head, rest @ ..] => match v {
            Value::Object(o) => o.get_mut(*head).is_some_and(|c| remove_path(c, rest)),
            Value::Array(a) => match head.parse::<usize>() {
                Ok(i) => a.get_mut(i).is_some_and(|c| remove_path(c, rest)),
                Err(_) => remove_from_all(a, path),
            },
            _ => false,
        },
    }
}
