//! Teams chats and channels: listing them and their messages (as text),
//! and, once approved, sending, posting and replying.

use serde_json::{Value, json};

use super::{arg_str, list, opt_bool, opt_str, page, pick, seg, top};
use crate::graph::client::{Request, json};
use crate::graph::text::{cap, html_to_text};

/// The longest message text returned, in characters.
const MAX_MESSAGE_CHARS: usize = 4000;

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "list_chats" => {
            let value = json(
                page(args, "me/chats")
                    .query("$expand", "members,lastMessagePreview")
                    .query("$orderby", "lastMessagePreview/createdDateTime desc")
                    .query("$top", top(args, 20, 50)),
            )
            .await?;
            Ok(list(&value, |chat| {
                let mut out = pick(chat, &["id", "topic", "chatType", "webUrl"]);
                let members: Vec<&str> = chat["members"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m["displayName"].as_str())
                    .collect();
                out["members"] = members.into();
                let last = &chat["lastMessagePreview"];
                if !last.is_null() {
                    out["last"] = json!({
                        "from": last["from"]["user"]["displayName"],
                        "at": last["createdDateTime"],
                        "text": cap(&html_to_text(last["body"]["content"].as_str().unwrap_or("")), 300),
                    });
                }
                out
            }))
        }
        "get_chat_messages" => {
            let chat = arg_str(args, "chat_id")?;
            let path = format!("chats/{}/messages", seg(&chat));
            let value = json(page(args, &path).query("$top", top(args, 30, 50))).await?;
            Ok(list(&value, message))
        }
        "send_chat_message" => {
            let chat = arg_str(args, "chat_id")?;
            let body =
                json!({ "body": { "contentType": "text", "content": arg_str(args, "text")? } });
            let sent = json(Request::post(
                &format!("chats/{}/messages", seg(&chat)),
                body,
            ))
            .await?;
            Ok(json!({ "status": "sent", "id": sent["id"], "webUrl": sent["webUrl"] }))
        }
        "list_teams" => {
            let value = json(Request::get("me/joinedTeams")).await?;
            Ok(list(&value, |t| {
                pick(t, &["id", "displayName", "description"])
            }))
        }
        "list_channels" => {
            let team = arg_str(args, "team_id")?;
            let value = json(Request::get(&format!("teams/{}/channels", seg(&team)))).await?;
            Ok(list(&value, |c| {
                pick(
                    c,
                    &[
                        "id",
                        "displayName",
                        "description",
                        "membershipType",
                        "webUrl",
                    ],
                )
            }))
        }
        "get_channel_messages" => {
            let team = arg_str(args, "team_id")?;
            let channel = arg_str(args, "channel_id")?;
            let path = format!("teams/{}/channels/{}/messages", seg(&team), seg(&channel));
            let mut request = page(args, &path).query("$top", top(args, 20, 50));
            if opt_bool(args, "with_replies").unwrap_or(true) {
                request = request.query("$expand", "replies");
            }
            let value = json(request).await?;
            Ok(list(&value, |m| {
                let mut out = message(m);
                let replies: Vec<Value> = m["replies"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(message)
                    .collect();
                if !replies.is_empty() {
                    out["replies"] = replies.into();
                }
                out
            }))
        }
        "post_channel_message" => {
            let team = arg_str(args, "team_id")?;
            let channel = arg_str(args, "channel_id")?;
            let mut body =
                json!({ "body": { "contentType": "text", "content": arg_str(args, "text")? } });
            if let Some(subject) = opt_str(args, "subject") {
                body["subject"] = subject.into();
            }
            let path = format!("teams/{}/channels/{}/messages", seg(&team), seg(&channel));
            let sent = json(Request::post(&path, body)).await?;
            Ok(json!({ "status": "posted", "id": sent["id"], "webUrl": sent["webUrl"] }))
        }
        "reply_channel_message" => {
            let team = arg_str(args, "team_id")?;
            let channel = arg_str(args, "channel_id")?;
            let parent = arg_str(args, "message_id")?;
            let body =
                json!({ "body": { "contentType": "text", "content": arg_str(args, "text")? } });
            let path = format!(
                "teams/{}/channels/{}/messages/{}/replies",
                seg(&team),
                seg(&channel),
                seg(&parent)
            );
            let sent = json(Request::post(&path, body)).await?;
            Ok(json!({ "status": "posted", "id": sent["id"], "webUrl": sent["webUrl"] }))
        }
        _ => Err(format!("Unknown Teams tool: {name}")),
    }
}

/// A chat or channel message: who, when, and its text.
fn message(m: &Value) -> Value {
    let mut out = pick(
        m,
        &["id", "createdDateTime", "subject", "webUrl", "messageType"],
    );
    let from = m["from"]["user"]["displayName"]
        .as_str()
        .or_else(|| m["from"]["application"]["displayName"].as_str());
    if let Some(from) = from {
        out["from"] = from.into();
    }
    let content = m["body"]["content"].as_str().unwrap_or("");
    let text = if m["body"]["contentType"] == "html" {
        html_to_text(content)
    } else {
        content.to_string()
    };
    out["text"] = cap(&text, MAX_MESSAGE_CHARS).into();
    let mentions: Vec<&str> = m["mentions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x["mentionText"].as_str())
        .collect();
    if !mentions.is_empty() {
        out["mentions"] = mentions.into();
    }
    if m["deletedDateTime"].is_string() {
        out["deleted"] = true.into();
    }
    out
}
