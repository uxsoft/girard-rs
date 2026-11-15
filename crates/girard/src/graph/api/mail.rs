//! Outlook mail: search, list and read messages and their attachments;
//! drafts; and, once approved, sending, replying, moving and flagging.

use base64::Engine as _;
use serde_json::{Value, json};

use super::{
    addresses, arg_str, is_text, list, opt_bool, opt_str, page, pick, recipients, save_download,
    seg, strings, top,
};
use crate::graph::client::{Request, json};
use crate::graph::text::{MAX_TEXT_CHARS, cap};

const SUMMARY: &str = "id,subject,from,toRecipients,receivedDateTime,bodyPreview,isRead,flag,\
hasAttachments,importance,webLink,conversationId";

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "search_mail" => {
            let query = arg_str(args, "query")?;
            let quoted = format!("\"{}\"", query.replace('"', ""));
            let value = json(
                page(args, "me/messages")
                    .query("$search", quoted)
                    .query("$top", top(args, 15, 50))
                    .query("$select", SUMMARY),
            )
            .await?;
            Ok(list(&value, summary))
        }
        "list_mail" => {
            let folder = opt_str(args, "folder").unwrap_or_else(|| "inbox".into());
            let path = format!("me/mailFolders/{}/messages", seg(&folder));
            // Sorting by date needs the date in the filter, first.
            let since = opt_str(args, "since").unwrap_or_else(|| "1900-01-01T00:00:00Z".into());
            let mut filter = vec![format!("receivedDateTime ge {since}")];
            if opt_bool(args, "unread_only").unwrap_or(false) {
                filter.push("isRead eq false".into());
            }
            if opt_bool(args, "flagged_only").unwrap_or(false) {
                filter.push("flag/flagStatus eq 'flagged'".into());
            }
            if let Some(from) = opt_str(args, "from") {
                filter.push(format!(
                    "from/emailAddress/address eq '{}'",
                    super::odata(&from)
                ));
            }
            let value = json(
                page(args, &path)
                    .query("$filter", filter.join(" and "))
                    .query("$orderby", "receivedDateTime desc")
                    .query("$top", top(args, 20, 50))
                    .query("$select", SUMMARY),
            )
            .await?;
            Ok(list(&value, summary))
        }
        "get_mail" => {
            let id = arg_str(args, "id")?;
            let path = format!("me/messages/{}", seg(&id));
            let message = json(
                Request::get(&path)
                    .query(
                        "$select",
                        format!("{SUMMARY},ccRecipients,bccRecipients,replyTo,body"),
                    )
                    .header("Prefer", "outlook.body-content-type=\"text\""),
            )
            .await?;
            let mut answer = summary(&message);
            answer["cc"] = addresses(&message["ccRecipients"]).into();
            answer["body"] = cap(
                message["body"]["content"].as_str().unwrap_or(""),
                MAX_TEXT_CHARS,
            )
            .into();
            if message["hasAttachments"].as_bool() == Some(true) {
                let attachments_path = format!("{path}/attachments");
                let attachments = json(
                    Request::get(&attachments_path)
                        .query("$select", "id,name,contentType,size,isInline"),
                )
                .await?;
                answer["attachments"] = list(&attachments, |a| {
                    pick(a, &["id", "name", "contentType", "size", "isInline"])
                })["items"]
                    .clone();
            }
            Ok(answer)
        }
        "get_attachment" => {
            let message = arg_str(args, "message_id")?;
            let attachment = arg_str(args, "attachment_id")?;
            let path = format!(
                "me/messages/{}/attachments/{}",
                seg(&message),
                seg(&attachment)
            );
            let value = json(Request::get(&path)).await?;
            let name = value["name"].as_str().unwrap_or("attachment").to_string();
            let content_type = value["contentType"].as_str().map(str::to_owned);
            let Some(content) = value["contentBytes"].as_str() else {
                return Ok(json!({
                    "name": name,
                    "note": "This attachment is an item or a link, not a file.",
                }));
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(content)
                .map_err(|_| "The attachment's content couldn't be read.".to_string())?;
            if is_text(&name, content_type.as_deref()) {
                return Ok(json!({
                    "name": name,
                    "text": cap(&String::from_utf8_lossy(&bytes), MAX_TEXT_CHARS),
                }));
            }
            let saved = save_download(&name, &bytes)?;
            Ok(json!({
                "name": name,
                "contentType": content_type,
                "size": bytes.len(),
                "saved_to": saved,
                "note": "Saved to a local file; read it with your file tools.",
            }))
        }
        "create_draft" => {
            let draft = json(Request::post("me/messages", message_body(args)?)).await?;
            Ok(json!({
                "id": draft["id"],
                "webLink": draft["webLink"],
                "note": "Saved in Drafts. send_draft sends it once the user approves.",
            }))
        }
        "reply_draft" => {
            let id = arg_str(args, "id")?;
            let action = if opt_bool(args, "reply_all").unwrap_or(false) {
                "createReplyAll"
            } else {
                "createReply"
            };
            let path = format!("me/messages/{}/{action}", seg(&id));
            let body = json!({ "comment": opt_str(args, "body").unwrap_or_default() });
            let draft = json(Request::post(&path, body)).await?;
            Ok(json!({
                "id": draft["id"],
                "webLink": draft["webLink"],
                "note": "Saved in Drafts. send_draft sends it once the user approves.",
            }))
        }
        "send_draft" => {
            let id = arg_str(args, "id")?;
            json(Request::post(
                &format!("me/messages/{}/send", seg(&id)),
                json!({}),
            ))
            .await?;
            Ok(json!({ "status": "sent" }))
        }
        "send_mail" => {
            let body = json!({ "message": message_body(args)?, "saveToSentItems": true });
            json(Request::post("me/sendMail", body)).await?;
            Ok(json!({ "status": "sent" }))
        }
        "reply_mail" => {
            let id = arg_str(args, "id")?;
            let action = if opt_bool(args, "reply_all").unwrap_or(false) {
                "replyAll"
            } else {
                "reply"
            };
            let body = json!({ "comment": arg_str(args, "body")? });
            json(Request::post(
                &format!("me/messages/{}/{action}", seg(&id)),
                body,
            ))
            .await?;
            Ok(json!({ "status": "sent" }))
        }
        "move_mail" => {
            let id = arg_str(args, "id")?;
            let body = json!({ "destinationId": arg_str(args, "folder")? });
            let moved = json(Request::post(
                &format!("me/messages/{}/move", seg(&id)),
                body,
            ))
            .await?;
            Ok(json!({ "status": "moved", "id": moved["id"] }))
        }
        "flag_mail" => {
            let id = arg_str(args, "id")?;
            let mut body = json!({});
            if let Some(flag) = opt_str(args, "flag") {
                body["flag"] = json!({ "flagStatus": flag });
            }
            if let Some(read) = opt_bool(args, "read") {
                body["isRead"] = read.into();
            }
            json(Request::patch(&format!("me/messages/{}", seg(&id)), body)).await?;
            Ok(json!({ "status": "changed" }))
        }
        _ => Err(format!("Unknown mail tool: {name}")),
    }
}

fn summary(message: &Value) -> Value {
    let mut out = pick(
        message,
        &[
            "id",
            "subject",
            "receivedDateTime",
            "bodyPreview",
            "isRead",
            "hasAttachments",
            "importance",
            "webLink",
            "conversationId",
        ],
    );
    out["from"] = super::address(&message["from"]).into();
    out["to"] = addresses(&message["toRecipients"]).into();
    if let Some(flag) = message["flag"]["flagStatus"].as_str()
        && flag != "notFlagged"
    {
        out["flag"] = flag.into();
    }
    out
}

/// A Graph `message` from `to`, `cc`, `bcc`, `subject`, `body` (text) or
/// `body_html`.
fn message_body(args: &Value) -> Result<Value, String> {
    let to = strings(args, "to");
    if to.is_empty() {
        return Err("`to` needs at least one address.".into());
    }
    let (content_type, content) = match opt_str(args, "body_html") {
        Some(html) => ("HTML", html),
        None => ("Text", opt_str(args, "body").unwrap_or_default()),
    };
    Ok(json!({
        "subject": opt_str(args, "subject").unwrap_or_default(),
        "body": { "contentType": content_type, "content": content },
        "toRecipients": recipients(&to),
        "ccRecipients": recipients(&strings(args, "cc")),
        "bccRecipients": recipients(&strings(args, "bcc")),
    }))
}
