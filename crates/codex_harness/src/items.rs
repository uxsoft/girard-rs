use super::*;

pub(super) fn join_text(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().or_else(|| p["text"].as_str()))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn file_change_input(item: &Value) -> Value {
    let changes = item["changes"].as_array().cloned().unwrap_or_default();
    let paths: Vec<&str> = changes.iter().filter_map(|c| c["path"].as_str()).collect();
    let diff = changes
        .iter()
        .filter_map(|c| c["diff"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let files: Vec<Value> = changes
        .iter()
        .filter(|c| c["path"].is_string() && c["diff"].is_string())
        .map(|c| json!({"path": c["path"], "kind": c["kind"], "diff": c["diff"]}))
        .collect();
    json!({"file_path": paths.join(", "), "diff": diff, "changes": files})
}

/// A turn's `input`: the text with any non-image attachments listed by path,
/// then the attached pictures.
pub(super) fn user_input(text: &str, attachments: &[Attachment]) -> Value {
    let files: Vec<&std::path::Path> = attachments
        .iter()
        .filter(|a| matches!(a, Attachment::File { .. }))
        .map(Attachment::path)
        .collect();
    let text = agent_core::with_files_note(text, &files);
    let mut input = Vec::new();
    if !text.is_empty() {
        input.push(json!({"type": "text", "text": text, "text_elements": []}));
    }
    for attachment in attachments {
        if let Attachment::Image { path, .. } = attachment {
            input.push(json!({"type": "localImage", "path": path}));
        }
    }
    Value::Array(input)
}
