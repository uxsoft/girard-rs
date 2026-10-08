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
    json!({"file_path": paths.join(", "), "diff": diff})
}
