//! The Microsoft 365 tools: what agents see of them. They reach Graph
//! through the user's Entra app ([`crate::graph`]); only the tools of the
//! areas the user turned on and signed in to, that the app is approved
//! for, are offered, and every write waits for the user's approval in the
//! caller's chat.

use serde_json::{Value, json};

use super::{ToolCall, tools::Tool};
use crate::graph::{self, Area};

/// The group's id.
pub const GROUP: &str = "microsoft365";

/// A call to one of the tools.
#[derive(Debug, PartialEq)]
pub struct GraphCall {
    pub tool: &'static str,
    pub args: Value,
}

fn parse(tool: &'static str, args: &Value) -> Result<ToolCall, String> {
    if !args.is_object() && !args.is_null() {
        return Err("The arguments must be an object.".into());
    }
    let args = if args.is_null() {
        json!({})
    } else {
        args.clone()
    };
    Ok(ToolCall::Graph(GraphCall { tool, args }))
}

/// The area of tool `name`, if it is one of these.
pub fn area(name: &str) -> Option<Area> {
    graph::api::spec(name).map(|s| s.area)
}

/// Whether `name` is one of these and writes, so it waits for the user's
/// approval.
pub fn writes(name: &str) -> bool {
    graph::api::spec(name).is_some_and(|s| s.write)
}

/// Whether `name` is offered now: it isn't one of these, or its area is
/// turned on and signed in to, and the app is approved for what it needs.
pub fn ready(name: &str) -> bool {
    graph::api::spec(name).is_none_or(|spec| {
        graph::client::connected_areas().contains(&spec.area) && graph::client::allows(spec.needs)
    })
}

macro_rules! tool {
    ($name:literal, $description:expr, $schema:expr) => {
        Tool {
            name: $name,
            description: $description,
            schema: $schema,
            parse: |args| parse($name, args),
        }
    };
}

fn s(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn list_of(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "description": description })
}

fn flag(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}

fn count(description: &str, max: u64) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": max, "description": description })
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

const NEXT: &str = "The `next` link from the previous page, for the page after it.";

pub const TOOLS: &[Tool] = &[
    // MARK: Mail
    tool!(
        "search_mail",
        "Search the user's Outlook mail (KQL, e.g. `from:martin subject:pilot`, or plain words). \
Returns message summaries with id, subject, from, received time, preview and webLink.",
        || object(
            json!({ "query": s("What to search for."), "top": count("How many, default 15.", 50), "next": s(NEXT) }),
            &["query"]
        )
    ),
    tool!(
        "list_mail",
        "List messages in a mail folder, newest first: `inbox` by default, or `sentitems`, \
`drafts`, `archive` or a folder id. Filter by unread, flagged, sender or since a time.",
        || object(
            json!({
                "folder": s("Folder name or id; default inbox."),
                "unread_only": flag("Only unread messages."),
                "flagged_only": flag("Only flagged messages."),
                "from": s("Only from this address."),
                "since": s("Only received after this ISO 8601 time, e.g. 2026-11-13T00:00:00Z."),
                "top": count("How many, default 20.", 50),
                "next": s(NEXT),
            }),
            &[]
        )
    ),
    tool!(
        "get_mail",
        "Read one message: its recipients, body as text and the list of its attachments.",
        || object(json!({ "id": s("The message id.") }), &["id"])
    ),
    tool!(
        "get_attachment",
        "Read a mail attachment: text files come back as text, others are saved to a local file \
whose path is returned.",
        || object(
            json!({ "message_id": s("The message id."), "attachment_id": s("The attachment id from get_mail.") }),
            &["message_id", "attachment_id"]
        )
    ),
    tool!(
        "create_draft",
        "Save a new email in the user's Drafts without sending it. Returns its id and webLink; \
send it with send_draft once it's right.",
        mail_schema
    ),
    tool!(
        "reply_draft",
        "Save a reply (or reply-all) to a message in Drafts without sending it; the original is \
quoted below `body`.",
        || object(
            json!({ "id": s("The message to reply to."), "body": s("The reply text."), "reply_all": flag("Reply to everyone.") }),
            &["id"]
        )
    ),
    tool!(
        "send_draft",
        "Send a draft. The user approves it first.",
        || object(json!({ "id": s("The draft's id.") }), &["id"])
    ),
    tool!(
        "send_mail",
        "Send a new email. The user sees it and approves it first; prefer create_draft when the \
user may want to edit it.",
        mail_schema
    ),
    tool!(
        "reply_mail",
        "Reply (or reply-all) to a message right away. The user approves it first.",
        || object(
            json!({ "id": s("The message to reply to."), "body": s("The reply text."), "reply_all": flag("Reply to everyone.") }),
            &["id", "body"]
        )
    ),
    tool!(
        "move_mail",
        "Move a message to another folder (`archive`, `deleteditems`, `inbox` or a folder id). \
The user approves it first.",
        || object(
            json!({ "id": s("The message id."), "folder": s("Folder name or id.") }),
            &["id", "folder"]
        )
    ),
    tool!(
        "flag_mail",
        "Flag a message (`flagged`, `complete`, `notFlagged`) and/or mark it read or unread. The \
user approves it first.",
        || object(
            json!({
                "id": s("The message id."),
                "flag": { "type": "string", "enum": ["flagged", "complete", "notFlagged"] },
                "read": flag("Mark read (true) or unread (false)."),
            }),
            &["id"]
        )
    ),
    // MARK: Calendar
    tool!(
        "list_events",
        "List the user's calendar events between two times, in order, with attendees, location, \
Teams join link and the user's response. Times come back in UTC.",
        || object(
            json!({
                "start": s("ISO 8601 with offset, e.g. 2026-11-16T00:00:00+01:00."),
                "end": s("ISO 8601 with offset."),
                "top": count("How many, default 50.", 100),
                "next": s(NEXT),
            }),
            &["start", "end"]
        )
    ),
    tool!(
        "get_event",
        "Read one event, with its body as text.",
        || object(json!({ "id": s("The event id.") }), &["id"])
    ),
    tool!(
        "find_meeting_times",
        "Suggest times when the user and `attendees` are free for a meeting of `duration_minutes` \
between `start` and `end`.",
        || object(
            json!({
                "attendees": list_of("Email addresses."),
                "duration_minutes": count("Meeting length; default 30.", 480),
                "start": s("Earliest, ISO 8601 with offset."),
                "end": s("Latest, ISO 8601 with offset."),
            }),
            &["start", "end"]
        )
    ),
    tool!(
        "get_schedule",
        "The busy times of people (by email) between two times.",
        || object(
            json!({ "people": list_of("Email addresses."), "start": s("ISO 8601 with offset."), "end": s("ISO 8601 with offset.") }),
            &["people", "start", "end"]
        )
    ),
    tool!(
        "create_event",
        "Create an event in the user's calendar, inviting `attendees`; `online` adds a Teams \
meeting. The user approves it first.",
        || object(
            json!({
                "subject": s("The title."),
                "start": s("ISO 8601 with offset, or local to `time_zone`."),
                "end": s("ISO 8601 with offset, or local to `time_zone`."),
                "time_zone": s("Windows or IANA time zone for times without an offset."),
                "attendees": list_of("Email addresses to invite."),
                "location": s("Room or place."),
                "body": s("The description."),
                "online": flag("Add a Teams meeting."),
            }),
            &["subject", "start", "end"]
        )
    ),
    tool!(
        "update_event",
        "Change an event's subject, times, location or description. The user approves it first.",
        || object(
            json!({
                "id": s("The event id."),
                "subject": s("New title."),
                "start": s("New start."),
                "end": s("New end."),
                "time_zone": s("Time zone for times without an offset."),
                "location": s("New location."),
                "body": s("New description."),
            }),
            &["id"]
        )
    ),
    tool!(
        "respond_event",
        "Accept, decline or tentatively accept an invitation. The user approves it first.",
        || object(
            json!({
                "id": s("The event id."),
                "response": { "type": "string", "enum": ["accept", "decline", "tentative"] },
                "comment": s("A note to the organizer."),
                "send_response": flag("Tell the organizer; default true."),
            }),
            &["id", "response"]
        )
    ),
    tool!(
        "cancel_event",
        "Cancel a meeting the user organizes, telling attendees. The user approves it first.",
        || object(
            json!({ "id": s("The event id."), "comment": s("A note to attendees.") }),
            &["id"]
        )
    ),
    // MARK: Meetings
    tool!(
        "get_online_meeting",
        "Find a Teams meeting by its join link, or by the calendar event it belongs to, for its \
transcripts and recordings.",
        || object(
            json!({ "join_url": s("The meeting's join link."), "event_id": s("Or the calendar event's id.") }),
            &[]
        )
    ),
    tool!(
        "list_transcripts",
        "List a Teams meeting's transcripts.",
        || object(
            json!({ "meeting_id": s("From get_online_meeting.") }),
            &["meeting_id"]
        )
    ),
    tool!(
        "get_transcript",
        "Read a meeting transcript as text, one line per speaker turn with its time: the latest \
one unless `transcript_id` is given.",
        || object(
            json!({ "meeting_id": s("From get_online_meeting."), "transcript_id": s("From list_transcripts.") }),
            &["meeting_id"]
        )
    ),
    tool!(
        "list_recordings",
        "List a Teams meeting's recordings.",
        || object(
            json!({ "meeting_id": s("From get_online_meeting.") }),
            &["meeting_id"]
        )
    ),
    // MARK: Teams
    tool!(
        "list_chats",
        "List the user's Teams chats, most recently active first, with members and the last \
message.",
        || object(
            json!({ "top": count("How many, default 20.", 50), "next": s(NEXT) }),
            &[]
        )
    ),
    tool!(
        "get_chat_messages",
        "Read a chat's messages, newest first, as text.",
        || object(
            json!({ "chat_id": s("The chat id."), "top": count("How many, default 30.", 50), "next": s(NEXT) }),
            &["chat_id"]
        )
    ),
    tool!(
        "send_chat_message",
        "Send a message to a Teams chat. The user approves it first.",
        || object(
            json!({ "chat_id": s("The chat id."), "text": s("The message.") }),
            &["chat_id", "text"]
        )
    ),
    tool!(
        "list_teams",
        "List the teams the user is a member of.",
        || object(json!({}), &[])
    ),
    tool!("list_channels", "List a team's channels.", || object(
        json!({ "team_id": s("The team id.") }),
        &["team_id"]
    )),
    tool!(
        "get_channel_messages",
        "Read a channel's latest posts as text, with their replies.",
        || object(
            json!({
                "team_id": s("The team id."),
                "channel_id": s("The channel id."),
                "with_replies": flag("Include replies; default true."),
                "top": count("How many posts, default 20.", 50),
                "next": s(NEXT),
            }),
            &["team_id", "channel_id"]
        )
    ),
    tool!(
        "post_channel_message",
        "Start a new post in a channel. The user approves it first.",
        || object(
            json!({ "team_id": s("The team id."), "channel_id": s("The channel id."), "subject": s("Optional subject."), "text": s("The post.") }),
            &["team_id", "channel_id", "text"]
        )
    ),
    tool!(
        "reply_channel_message",
        "Reply to a channel post. The user approves it first.",
        || object(
            json!({ "team_id": s("The team id."), "channel_id": s("The channel id."), "message_id": s("The post to reply to."), "text": s("The reply.") }),
            &["team_id", "channel_id", "message_id", "text"]
        )
    ),
    // MARK: Files
    tool!(
        "search_files",
        "Search OneDrive and SharePoint files the user can open.",
        || object(
            json!({ "query": s("What to search for."), "top": count("How many, default 15.", 25) }),
            &["query"]
        )
    ),
    tool!(
        "list_recent_files",
        "List the files the user worked on recently.",
        || object(json!({ "top": count("How many, default 20.", 50) }), &[])
    ),
    tool!(
        "list_shared_files",
        "List files recently shared with the user.",
        || object(json!({ "top": count("How many, default 20.", 50) }), &[])
    ),
    tool!(
        "get_file",
        "A file's or folder's details, by id (with `drive_id` for files outside the user's \
OneDrive) or by path in the user's OneDrive.",
        file_schema
    ),
    tool!(
        "read_file",
        "Read a file: text files come back as text; Word, PowerPoint and Excel files are \
converted to PDF and, like other files, saved to a local file whose path is returned.",
        file_schema
    ),
    // MARK: People
    tool!(
        "get_me",
        "The signed-in user: name, email, title, department, office.",
        || object(json!({}), &[])
    ),
    tool!(
        "find_people",
        "Find people the user works with by name or email.",
        || object(
            json!({ "query": s("A name or address."), "top": count("How many, default 10.", 25) }),
            &["query"]
        )
    ),
    tool!(
        "get_user",
        "Look up someone in the directory by email or id.",
        || object(json!({ "user": s("Email or id.") }), &["user"])
    ),
    tool!(
        "get_manager",
        "The manager of the user, or of `user`.",
        || object(json!({ "user": s("Email or id; default the user.") }), &[])
    ),
    tool!(
        "get_direct_reports",
        "The direct reports of the user, or of `user`.",
        || object(json!({ "user": s("Email or id; default the user.") }), &[])
    ),
    tool!(
        "get_presence",
        "Teams presence (available, busy, away…) of people by email, or of the user.",
        || object(
            json!({ "users": list_of("Emails or ids; empty for the user.") }),
            &[]
        )
    ),
    tool!(
        "list_contacts",
        "List the user's Outlook contacts, optionally those whose name starts with `query`.",
        || object(
            json!({ "query": s("Start of a name."), "top": count("How many, default 20.", 50), "next": s(NEXT) }),
            &[]
        )
    ),
    // MARK: Tasks
    tool!(
        "list_todo_lists",
        "List the user's Microsoft To Do lists.",
        || object(json!({}), &[])
    ),
    tool!(
        "list_todo_tasks",
        "List the open tasks in a To Do list (the default list unless `list_id` is given).",
        || object(
            json!({ "list_id": s("The list id."), "include_completed": flag("Include completed tasks."), "top": count("How many, default 50.", 100) }),
            &[]
        )
    ),
    tool!(
        "create_todo_task",
        "Add a task to a To Do list (the default list unless `list_id` is given). The user \
approves it first.",
        || object(
            json!({
                "list_id": s("The list id."),
                "title": s("The task."),
                "due": s("Due, ISO 8601 with offset."),
                "body": s("Notes."),
                "important": flag("Mark important."),
            }),
            &["title"]
        )
    ),
    tool!(
        "update_todo_task",
        "Change a To Do task's title, status (`notStarted`, `inProgress`, `completed`) or due \
date. The user approves it first.",
        || object(
            json!({
                "list_id": s("The list id; default list when left out."),
                "task_id": s("The task id."),
                "title": s("New title."),
                "status": { "type": "string", "enum": ["notStarted", "inProgress", "completed", "waitingOnOthers", "deferred"] },
                "due": s("New due date, ISO 8601 with offset."),
            }),
            &["task_id"]
        )
    ),
    tool!(
        "list_planner_tasks",
        "List the Planner tasks assigned to the user, open ones unless `include_completed`.",
        || object(
            json!({
                "include_completed": flag("Include completed tasks."),
                "top": count("About how many, default 50.", 200),
                "next": s(NEXT),
            }),
            &[]
        )
    ),
    tool!(
        "create_planner_task",
        "Create a task in a Planner plan, assigned to the user unless `assign_to_me` is false. \
The user approves it first.",
        || object(
            json!({
                "plan_id": s("The plan id, e.g. from list_planner_tasks."),
                "bucket_id": s("The bucket id."),
                "title": s("The task."),
                "due": s("Due, ISO 8601 with offset."),
                "assign_to_me": flag("Assign it to the user; default true."),
            }),
            &["plan_id", "title"]
        )
    ),
    // MARK: Search
    tool!(
        "m365_search",
        "One Microsoft Search across the user's mail, Teams chats, calendar events and \
OneDrive/SharePoint files. Best for open-ended questions (\"what did we decide about X\").",
        || object(
            json!({
                "query": s("What to search for."),
                "types": {
                    "type": "array",
                    "items": { "type": "string", "enum": ["message", "chatMessage", "event", "driveItem", "listItem"] },
                    "description": "Kinds to search; all when left out.",
                },
                "top": count("Hits per kind, default 10.", 25),
            }),
            &["query"]
        )
    ),
];

fn mail_schema() -> Value {
    object(
        json!({
            "to": list_of("Recipient addresses."),
            "cc": list_of("Cc addresses."),
            "bcc": list_of("Bcc addresses."),
            "subject": s("The subject."),
            "body": s("The text."),
            "body_html": s("HTML instead of `body`, for formatting."),
        }),
        &["to", "subject"],
    )
}

fn file_schema() -> Value {
    object(
        json!({
            "id": s("The item id."),
            "drive_id": s("Its drive's id, from search results."),
            "path": s("Or a path in the user's OneDrive, e.g. Documents/plan.docx."),
        }),
        &[],
    )
}

/// What the server's instructions say about the tools that are on.
pub fn instructions(tools: &[&str]) -> Option<String> {
    if tools.is_empty() {
        return None;
    }
    let areas: Vec<&str> = Area::ALL
        .iter()
        .filter(|a| tools.iter().any(|t| area(t) == Some(**a)))
        .map(|a| a.label())
        .collect();
    Some(format!(
        "The Microsoft 365 tools reach the user's {} through Microsoft Graph. Reads run \
straight away; tools that send, post or change anything show the user an approval card first and \
return {{\"status\":\"declined\"}} when they say no, so never retry a declined one. Prefer drafts \
(create_draft) when the user may want to edit a message. Use m365_search for open-ended questions. \
Only use links Graph returned; never build one.",
        areas.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_a_spec_and_every_spec_a_tool() {
        for tool in TOOLS {
            assert!(
                graph::api::spec(tool.name).is_some(),
                "{} has no spec",
                tool.name
            );
            assert_eq!(tool.definition()["inputSchema"]["type"], "object");
        }
        for spec in graph::api::SPECS {
            assert!(
                TOOLS.iter().any(|t| t.name == spec.name),
                "{} has no tool",
                spec.name
            );
        }
    }

    #[test]
    fn parses_calls() {
        let tool = TOOLS.iter().find(|t| t.name == "send_mail").unwrap();
        assert_eq!(
            (tool.parse)(&json!({ "to": ["a@b.c"] })).unwrap(),
            ToolCall::Graph(GraphCall {
                tool: "send_mail",
                args: json!({ "to": ["a@b.c"] }),
            })
        );
        assert!((tool.parse)(&json!("nope")).is_err());
        assert!(
            instructions(&["list_mail", "m365_search"])
                .unwrap()
                .contains("Mail, Microsoft Search")
        );
        assert_eq!(instructions(&[]), None);
    }
}
