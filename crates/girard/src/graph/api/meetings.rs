//! Teams meetings: finding one by its join link or calendar event, and its
//! transcripts (as speaker-tagged text) and recordings.

use serde_json::{Value, json};

use super::{arg_str, list, odata, opt_str, pick, seg};
use crate::graph::client::{Body, Request, json, send};
use crate::graph::text::{MAX_TEXT_CHARS, cap, vtt_to_text};

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "get_online_meeting" => {
            let join_url = match (opt_str(args, "join_url"), opt_str(args, "event_id")) {
                (Some(url), _) => url,
                (None, Some(event)) => {
                    let event = json(
                        Request::get(&format!("me/events/{}", seg(&event)))
                            .query("$select", "subject,onlineMeeting"),
                    )
                    .await?;
                    event["onlineMeeting"]["joinUrl"]
                        .as_str()
                        .ok_or("That event has no Teams meeting.")?
                        .to_string()
                }
                (None, None) => return Err("Give `join_url` or `event_id`.".into()),
            };
            let value = json(
                Request::get("me/onlineMeetings")
                    .query("$filter", format!("JoinWebUrl eq '{}'", odata(&join_url))),
            )
            .await?;
            let meeting = value["value"]
                .get(0)
                .ok_or("No meeting with that join link is yours to read.")?;
            Ok(pick(
                meeting,
                &[
                    "id",
                    "subject",
                    "startDateTime",
                    "endDateTime",
                    "joinWebUrl",
                ],
            ))
        }
        "list_transcripts" => {
            let meeting = arg_str(args, "meeting_id")?;
            let value = json(Request::get(&format!(
                "me/onlineMeetings/{}/transcripts",
                seg(&meeting)
            )))
            .await?;
            Ok(list(&value, |t| {
                pick(t, &["id", "createdDateTime", "endDateTime"])
            }))
        }
        "get_transcript" => {
            let meeting = arg_str(args, "meeting_id")?;
            let transcript = match opt_str(args, "transcript_id") {
                Some(id) => id,
                None => {
                    // The latest one.
                    let value = json(Request::get(&format!(
                        "me/onlineMeetings/{}/transcripts",
                        seg(&meeting)
                    )))
                    .await?;
                    // The list isn't in order; the latest is the one
                    // created last.
                    value["value"]
                        .as_array()
                        .and_then(|all| {
                            all.iter().max_by(|a, b| {
                                let at = |t: &Value| {
                                    t["createdDateTime"].as_str().unwrap_or("").to_string()
                                };
                                at(a).cmp(&at(b))
                            })
                        })
                        .and_then(|t| t["id"].as_str())
                        .ok_or("This meeting has no transcript.")?
                        .to_string()
                }
            };
            let path = format!(
                "me/onlineMeetings/{}/transcripts/{}/content",
                seg(&meeting),
                seg(&transcript)
            );
            let vtt = match send(Request::get(&path).query("$format", "text/vtt")).await? {
                Body::Bytes(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Body::Json(value) => value.as_str().unwrap_or_default().to_string(),
            };
            Ok(json!({
                "transcript_id": transcript,
                "text": cap(&vtt_to_text(&vtt), MAX_TEXT_CHARS * 3),
            }))
        }
        "list_recordings" => {
            let meeting = arg_str(args, "meeting_id")?;
            let value = json(Request::get(&format!(
                "me/onlineMeetings/{}/recordings",
                seg(&meeting)
            )))
            .await?;
            Ok(list(&value, |r| {
                pick(r, &["id", "createdDateTime", "endDateTime"])
            }))
        }
        _ => Err(format!("Unknown meetings tool: {name}")),
    }
}
