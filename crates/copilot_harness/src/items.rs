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

/// An ACP tool call as Girard shows it.
#[derive(Debug, PartialEq)]
pub(super) struct MappedTool {
    pub name: String,
    pub input: Value,
    /// It is an MCP server's tool, and `name` is its `<server>-<tool>` title.
    pub mcp: bool,
}

/// Whether ACP tool call `call` is an MCP server's tool: Girard's, one of
/// Copilot's own configuration, or its built-in GitHub server's. Copilot
/// titles those with the name the model calls, `<server>-<tool>`, and its
/// own tools with a phrase ("Viewing /a.rs") or an argument: a shell call's
/// command or description (CLI 1.0.125). The kind doesn't tell: an MCP
/// tool's comes from its annotations.
fn is_mcp_tool(call: &Value) -> bool {
    // Without its input, a title can't be told from an argument.
    let Some(input) = call["rawInput"].as_object() else {
        return false;
    };
    let title = call["title"].as_str().unwrap_or_default();
    title
        .split_once('-')
        .is_some_and(|(server, tool)| !server.is_empty() && !tool.is_empty())
        && title
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && input.values().all(|value| value != title)
}

/// The server among `keys` whose tool is called `name` (`<key>-<tool>`), as
/// far as that is certain: the tools of a server the user trusts run without
/// asking, so when in doubt it is nobody's. `title` is what the permission
/// request calls the tool: its own name, or a display title the server
/// chose.
///
/// Both halves may contain `-`. `github-mcp-server-get_me` isn't a tool of a
/// server called `github`, and `docs-2-get` may be one of `docs` or `docs-2`.
pub(super) fn server_of<'a>(name: &str, title: &str, keys: &'a [String]) -> Option<&'a str> {
    let mut matches = keys.iter().filter_map(|key| {
        let tool = name.strip_prefix(key.as_str())?.strip_prefix('-')?;
        Some((key.as_str(), tool))
    });
    let (key, tool) = matches.next()?;
    let certain = matches.next().is_none() && (tool == title || !tool.contains('-'));
    certain.then_some(key)
}

/// Maps one of Copilot's own ACP tool calls onto a Claude Code tool name and
/// input; an MCP server's tool keeps its title.
pub(super) fn map_tool(call: &Value) -> MappedTool {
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
    let mcp = is_mcp_tool(call);
    let name = match call["kind"].as_str().unwrap_or_default() {
        _ if mcp => {
            return MappedTool {
                name: title,
                input,
                mcp,
            };
        }
        "execute" => "Bash",
        "edit" | "delete" | "move" => "Edit",
        "read" => "Read",
        "search" => "Grep",
        "fetch" => "WebFetch",
        _ => {
            return MappedTool {
                name: title,
                input,
                mcp,
            };
        }
    };
    if let Some(path) = path
        && input["file_path"].is_null()
    {
        input["file_path"] = json!(path);
    }
    if name == "Edit"
        && let Some(changes) = diffs(&call["content"])
    {
        input["changes"] = changes;
    }
    if name == "Grep" && input["pattern"].is_null() {
        input["pattern"] = raw["query"].clone();
    }
    MappedTool {
        name: name.to_string(),
        input,
        mcp,
    }
}

/// The diffs in a tool call's ACP `content`, as `changes` of its input.
pub(super) fn diffs(content: &Value) -> Option<Value> {
    let changes: Vec<Value> = content
        .as_array()?
        .iter()
        .filter(|c| c["type"] == "diff" && c["path"].is_string() && c["newText"].is_string())
        .map(|c| json!({"path": c["path"], "old_text": c["oldText"], "new_text": c["newText"]}))
        .collect();
    (!changes.is_empty()).then(|| Value::Array(changes))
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
