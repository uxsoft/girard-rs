use super::*;

/// The mode id from a `configOptions` list.
pub(super) fn current_mode(v: &Value) -> Option<String> {
    v["configOptions"]
        .as_array()?
        .iter()
        .find(|o| o["id"] == "mode")?["currentValue"]
        .as_str()
        .map(|m| CopilotHarness.normalize_mode(m))
}

/// The images among a tool call's ACP content blocks.
pub(super) fn tool_images(content: &Value) -> Vec<ImageData> {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "content" && c["content"]["type"] == "image")
        .filter_map(|c| {
            Some(ImageData {
                media_type: c["content"]["mimeType"].as_str()?.to_string(),
                data: c["content"]["data"].as_str()?.to_string(),
            })
        })
        .collect()
}

pub(super) fn tool_content(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| match c["type"].as_str()? {
            "content" => c["content"]["text"].as_str().map(str::to_string),
            "diff" => Some(format!(
                "{}\n{}",
                c["path"].as_str().unwrap_or_default(),
                c["newText"].as_str().unwrap_or_default()
            )),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps an ACP tool call onto a Claude Code tool name and input.
pub(super) fn map_tool(call: &Value) -> (String, Value) {
    let raw = &call["rawInput"];
    let mut input = if raw.is_object() {
        raw.clone()
    } else {
        json!({})
    };
    let path = raw["path"]
        .as_str()
        .or_else(|| raw["file_path"].as_str())
        .or_else(|| call["locations"][0]["path"].as_str())
        .map(str::to_string);
    let title = call["title"].as_str().unwrap_or("Tool").to_string();
    let name = match call["kind"].as_str().unwrap_or_default() {
        "execute" => "Bash",
        "edit" | "delete" | "move" => "Edit",
        "read" => "Read",
        "search" => "Grep",
        "fetch" => "WebFetch",
        _ => return (title, input),
    };
    if let Some(path) = path
        && input["file_path"].is_null()
    {
        input["file_path"] = json!(path);
    }
    if name == "Grep" && input["pattern"].is_null() {
        input["pattern"] = raw["query"].clone();
    }
    (name.to_string(), input)
}

/// A `session/prompt` prompt: the text with non-image attachments (and
/// pictures, when the agent can't take them) listed by path, then the images.
pub(super) fn prompt_blocks(text: &str, attachments: &[Attachment], images: bool) -> Value {
    let mut blocks = Vec::new();
    let mut paths = Vec::new();
    for attachment in attachments {
        match images.then(|| attachment.read_image().ok()).flatten() {
            Some(image) => blocks.push(json!({
                "type": "image",
                "mimeType": image.media_type,
                "data": image.data,
            })),
            None => paths.push(attachment.path()),
        }
    }
    let text = agent_core::with_files_note(text, &paths);
    if !text.is_empty() || blocks.is_empty() {
        blocks.insert(0, json!({"type": "text", "text": text}));
    }
    Value::Array(blocks)
}
