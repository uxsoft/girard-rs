//! Outlook calendar: events in a range, free/busy and meeting times; and,
//! once approved, creating, changing, answering and cancelling events.
//! Times come back in UTC (`…Z`).

use serde_json::{Value, json};

use super::{
    address, addresses, arg_str, date_time, list, opt_bool, opt_str, page, pick, recipients, seg,
    strings, top, utc,
};
use crate::graph::client::{Request, json};
use crate::graph::text::{MAX_TEXT_CHARS, cap};

const SUMMARY: &str = "id,subject,start,end,isAllDay,isCancelled,location,organizer,attendees,\
isOnlineMeeting,onlineMeeting,responseStatus,showAs,webLink,bodyPreview";

const UTC: &str = "outlook.timezone=\"UTC\"";

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "list_events" => {
            let start = arg_str(args, "start")?;
            let end = arg_str(args, "end")?;
            let value = json(
                page(args, "me/calendarView")
                    .query("startDateTime", start)
                    .query("endDateTime", end)
                    .query("$orderby", "start/dateTime")
                    .query("$top", top(args, 50, 100))
                    .query("$select", SUMMARY)
                    .header("Prefer", UTC),
            )
            .await?;
            Ok(list(&value, summary))
        }
        "get_event" => {
            let id = arg_str(args, "id")?;
            let event = json(
                Request::get(&format!("me/events/{}", seg(&id)))
                    .query("$select", format!("{SUMMARY},body"))
                    .header(
                        "Prefer",
                        "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"",
                    ),
            )
            .await?;
            let mut answer = summary(&event);
            answer["body"] = cap(
                event["body"]["content"].as_str().unwrap_or(""),
                MAX_TEXT_CHARS,
            )
            .into();
            Ok(answer)
        }
        "find_meeting_times" => {
            let attendees: Vec<Value> = strings(args, "attendees")
                .iter()
                .map(|a| json!({ "type": "required", "emailAddress": { "address": a } }))
                .collect();
            let minutes = args
                .get("duration_minutes")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(5, 480);
            let body = json!({
                "attendees": attendees,
                "timeConstraint": {
                    "activityDomain": "work",
                    "timeSlots": [{
                        "start": date_time(&arg_str(args, "start")?, None),
                        "end": date_time(&arg_str(args, "end")?, None),
                    }],
                },
                "meetingDuration": format!("PT{minutes}M"),
                "maxCandidates": 10,
                "returnSuggestionReasons": true,
            });
            let value =
                json(Request::post("me/findMeetingTimes", body).header("Prefer", UTC)).await?;
            let suggestions: Vec<Value> = value["meetingTimeSuggestions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| {
                    json!({
                        "start": utc(&s["meetingTimeSlot"]["start"]),
                        "end": utc(&s["meetingTimeSlot"]["end"]),
                        "confidence": s["confidence"],
                        "reason": s["suggestionReason"],
                    })
                })
                .collect();
            Ok(json!({
                "suggestions": suggestions,
                "emptyReason": value["emptySuggestionsReason"],
            }))
        }
        "get_schedule" => {
            let people = strings(args, "people");
            if people.is_empty() {
                return Err("`people` needs at least one address.".into());
            }
            let body = json!({
                "schedules": people,
                "startTime": date_time(&arg_str(args, "start")?, None),
                "endTime": date_time(&arg_str(args, "end")?, None),
                "availabilityViewInterval": 30,
            });
            let value =
                json(Request::post("me/calendar/getSchedule", body).header("Prefer", UTC)).await?;
            Ok(list(&value, |s| {
                json!({
                    "person": s["scheduleId"],
                    "busy": s["scheduleItems"].as_array().map(|items| items.iter().map(|i| json!({
                        "start": utc(&i["start"]),
                        "end": utc(&i["end"]),
                        "status": i["status"],
                        "subject": i["subject"],
                    })).collect::<Vec<_>>()),
                    "error": s["error"]["message"],
                })
            }))
        }
        "create_event" => {
            let zone = opt_str(args, "time_zone");
            let mut body = json!({
                "subject": arg_str(args, "subject")?,
                "start": date_time(&arg_str(args, "start")?, zone.as_deref()),
                "end": date_time(&arg_str(args, "end")?, zone.as_deref()),
                "attendees": recipients(&strings(args, "attendees"))
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|mut a| { a["type"] = "required".into(); a })
                    .collect::<Vec<_>>(),
            });
            if let Some(text) = opt_str(args, "body") {
                body["body"] = json!({ "contentType": "Text", "content": text });
            }
            if let Some(location) = opt_str(args, "location") {
                body["location"] = json!({ "displayName": location });
            }
            if opt_bool(args, "online").unwrap_or(false) {
                body["isOnlineMeeting"] = true.into();
                body["onlineMeetingProvider"] = "teamsForBusiness".into();
            }
            let event = json(Request::post("me/events", body).header("Prefer", UTC)).await?;
            Ok(summary(&event))
        }
        "update_event" => {
            let id = arg_str(args, "id")?;
            let zone = opt_str(args, "time_zone");
            let mut body = json!({});
            if let Some(subject) = opt_str(args, "subject") {
                body["subject"] = subject.into();
            }
            if let Some(start) = opt_str(args, "start") {
                body["start"] = date_time(&start, zone.as_deref());
            }
            if let Some(end) = opt_str(args, "end") {
                body["end"] = date_time(&end, zone.as_deref());
            }
            if let Some(location) = opt_str(args, "location") {
                body["location"] = json!({ "displayName": location });
            }
            if let Some(text) = opt_str(args, "body") {
                body["body"] = json!({ "contentType": "Text", "content": text });
            }
            let event = json(
                Request::patch(&format!("me/events/{}", seg(&id)), body).header("Prefer", UTC),
            )
            .await?;
            Ok(summary(&event))
        }
        "respond_event" => {
            let id = arg_str(args, "id")?;
            let action = match arg_str(args, "response")?.as_str() {
                "accept" => "accept",
                "decline" => "decline",
                "tentative" => "tentativelyAccept",
                other => {
                    return Err(format!(
                        "Unknown response `{other}`; use accept, decline or tentative."
                    ));
                }
            };
            let body = json!({
                "comment": opt_str(args, "comment").unwrap_or_default(),
                "sendResponse": opt_bool(args, "send_response").unwrap_or(true),
            });
            json(Request::post(
                &format!("me/events/{}/{action}", seg(&id)),
                body,
            ))
            .await?;
            Ok(json!({ "status": "answered", "response": action }))
        }
        "cancel_event" => {
            let id = arg_str(args, "id")?;
            let body = json!({ "comment": opt_str(args, "comment").unwrap_or_default() });
            json(Request::post(
                &format!("me/events/{}/cancel", seg(&id)),
                body,
            ))
            .await?;
            Ok(json!({ "status": "cancelled" }))
        }
        _ => Err(format!("Unknown calendar tool: {name}")),
    }
}

fn summary(event: &Value) -> Value {
    let mut out = pick(
        event,
        &[
            "id",
            "subject",
            "isAllDay",
            "isCancelled",
            "showAs",
            "webLink",
            "bodyPreview",
        ],
    );
    out["start"] = utc(&event["start"]);
    out["end"] = utc(&event["end"]);
    if let Some(location) = event["location"]["displayName"]
        .as_str()
        .filter(|l| !l.is_empty())
    {
        out["location"] = location.into();
    }
    out["organizer"] = address(&event["organizer"]).into();
    let attendees = addresses(&event["attendees"]);
    if !attendees.is_empty() {
        out["attendees"] = attendees.into();
    }
    if let Some(join) = event["onlineMeeting"]["joinUrl"].as_str() {
        out["joinUrl"] = join.into();
    }
    if let Some(response) = event["responseStatus"]["response"].as_str() {
        out["myResponse"] = response.into();
    }
    out
}
