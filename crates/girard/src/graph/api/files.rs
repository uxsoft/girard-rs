//! OneDrive and SharePoint: searching files the user can open, recent and
//! shared ones, and reading them: text as text, Office documents
//! converted to PDF, everything else saved to a local file.

use serde_json::{Value, json};

use super::{FILES_ALL, arg_str, is_text, list, odata, opt_str, pick, save_download, seg, top};
use crate::graph::client::{self, Body, Request, json, send};
use crate::graph::text::{MAX_TEXT_CHARS, cap, html_to_text};

/// Files Graph converts to PDF on download.
const TO_PDF: [&str; 11] = [
    "doc", "docx", "dot", "dotx", "odt", "ppt", "pptx", "odp", "xls", "xlsx", "rtf",
];

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "search_files" => {
            let query = arg_str(args, "query")?;
            let size = args
                .get("top")
                .and_then(Value::as_u64)
                .unwrap_or(15)
                .clamp(1, 25);
            if !client::allows(FILES_ALL) {
                // Microsoft Search needs every file the user can open; with
                // only their own, their OneDrive is searched.
                let path = onedrive_search(&query);
                let value = json(Request::get(&path).query("$top", size.to_string())).await?;
                let hits: Vec<Value> = value["value"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|meta| {
                        let mut hit = item(meta);
                        hit["kind"] = "driveItem".into();
                        hit
                    })
                    .collect();
                return Ok(json!({
                    "count": hits.len(),
                    "items": hits,
                    "note": "Searched only the user's OneDrive: the app isn't approved for \
                files shared with them or SharePoint.",
                }));
            }
            let hits = super::search::query_kinds(&query, &["driveItem"], size).await?;
            Ok(json!({ "count": hits.len(), "items": hits }))
        }
        "list_recent_files" => {
            let value =
                json(Request::get("me/drive/recent").query("$top", top(args, 20, 50))).await?;
            Ok(list(&value, item))
        }
        "list_shared_files" => {
            let value =
                json(Request::get("me/insights/shared").query("$top", top(args, 20, 50))).await?;
            Ok(list(&value, |s| {
                let r = &s["resourceVisualization"];
                let mut out = json!({
                    "title": r["title"],
                    "type": r["type"],
                    "webUrl": s["resourceReference"]["webUrl"],
                    "sharedBy": s["lastShared"]["sharedBy"]["displayName"],
                    "sharedAt": s["lastShared"]["sharedDateTime"],
                });
                if let Some(id) = s["resourceReference"]["id"].as_str() {
                    // drives/{drive}/items/{item}
                    let parts: Vec<&str> = id.split('/').collect();
                    if let [_, drive, _, item] = parts.as_slice() {
                        out["driveId"] = (*drive).into();
                        out["id"] = (*item).into();
                    }
                }
                out
            }))
        }
        "get_file" => {
            let meta = json(Request::get(&item_path(args)?)).await?;
            Ok(item(&meta))
        }
        "read_file" => {
            let path = item_path(args)?;
            let meta = json(Request::get(&path)).await?;
            let name = meta["name"].as_str().unwrap_or("file").to_string();
            if meta["folder"].is_object() {
                return Err(format!("{name} is a folder."));
            }
            let mime = meta["file"]["mimeType"].as_str().map(str::to_owned);
            let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
            let content = format!("{path}/content");
            if is_text(&name, mime.as_deref()) {
                let text = match send(Request::get(&content)).await? {
                    Body::Bytes(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                    Body::Json(value) => value.to_string(),
                };
                let text = if matches!(ext.as_str(), "html" | "htm") {
                    html_to_text(&text)
                } else {
                    text
                };
                return Ok(json!({ "name": name, "text": cap(&text, MAX_TEXT_CHARS) }));
            }
            let (request, saved_name) = if TO_PDF.contains(&ext.as_str()) {
                (
                    Request::get(&content).query("format", "pdf"),
                    format!("{name}.pdf"),
                )
            } else {
                (Request::get(&content), name.clone())
            };
            let bytes = match send(request).await? {
                Body::Bytes(bytes) => bytes,
                Body::Json(value) => value.to_string().into_bytes(),
            };
            let saved = save_download(&saved_name, &bytes)?;
            Ok(json!({
                "name": name,
                "saved_to": saved,
                "size": bytes.len(),
                "note": "Saved to a local file; read it with your file tools.",
            }))
        }
        _ => Err(format!("Unknown files tool: {name}")),
    }
}

/// Where to search the user's OneDrive by name and content, which
/// `Files.Read` allows.
fn onedrive_search(query: &str) -> String {
    format!("me/drive/root/search(q='{}')", seg(&odata(query)))
}

/// The item `id` (in drive `drive_id`, or the user's own) or at `path`
/// in the user's OneDrive.
fn item_path(args: &Value) -> Result<String, String> {
    match (opt_str(args, "id"), opt_str(args, "path")) {
        (Some(id), _) => Ok(match opt_str(args, "drive_id") {
            Some(drive) => format!("drives/{}/items/{}", seg(&drive), seg(&id)),
            None => format!("me/drive/items/{}", seg(&id)),
        }),
        (None, Some(path)) => {
            let path: Vec<String> = path.trim_matches('/').split('/').map(seg).collect();
            Ok(format!("me/drive/root:/{}:", path.join("/")))
        }
        (None, None) => Err("Give `id` (and `drive_id`) or `path`.".into()),
    }
}

fn item(meta: &Value) -> Value {
    let mut out = pick(
        meta,
        &[
            "id",
            "name",
            "size",
            "webUrl",
            "lastModifiedDateTime",
            "createdDateTime",
        ],
    );
    let remote = &meta["remoteItem"];
    if let Some(drive) = meta["parentReference"]["driveId"]
        .as_str()
        .or_else(|| remote["parentReference"]["driveId"].as_str())
    {
        out["driveId"] = drive.into();
    }
    if remote.is_object()
        && let Some(id) = remote["id"].as_str()
    {
        out["id"] = id.into();
    }
    if let Some(by) = meta["lastModifiedBy"]["user"]["displayName"].as_str() {
        out["lastModifiedBy"] = by.into();
    }
    if meta["folder"].is_object() {
        out["folder"] = true.into();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_onedrive_by_an_encoded_literal() {
        assert_eq!(
            onedrive_search("O'Neil plan/v2"),
            "me/drive/root/search(q='O%27%27Neil%20plan%2Fv2')"
        );
    }
}
