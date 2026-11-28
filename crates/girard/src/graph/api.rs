//! The `microsoft365` tools: thin wrappers over Microsoft Graph v1.0 that
//! answer agent-friendly JSON (ids, names, links, bodies as text). Which
//! area each tool belongs to and whether it changes anything
//! ([`SPECS`]); writes reach [`run`] only once the user approved them.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use super::{Area, client::Request};

mod calendar;
mod files;
mod mail;
mod meetings;
mod people;
mod search;
mod tasks;
mod teams;

/// A tool's area, whether it sends, posts or changes something, and the
/// delegated permissions that let it work: any one of them is enough.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spec {
    pub name: &'static str,
    pub area: Area,
    pub write: bool,
    /// The permissions any one of which lets the tool work, the one to ask
    /// an admin for first.
    pub needs: &'static [&'static str],
}

const fn read(name: &'static str, area: Area, needs: &'static [&'static str]) -> Spec {
    Spec {
        name,
        area,
        write: false,
        needs,
    }
}

const fn write(name: &'static str, area: Area, needs: &'static [&'static str]) -> Spec {
    Spec {
        name,
        area,
        write: true,
        needs,
    }
}

// The permissions that let tools work, the least one first: the one to ask
// an admin for. Each also accepts the one its area's setup lists
// ([`Area::scopes`]), so apps set up that way keep every tool.
pub(super) const MAIL_READ: &[&str] = &["Mail.Read", "Mail.ReadWrite"];
const MAIL_WRITE: &[&str] = &["Mail.ReadWrite"];
const MAIL_SEND: &[&str] = &["Mail.Send"];
pub(super) const CALENDAR_READ: &[&str] = &[
    "Calendars.ReadBasic",
    "Calendars.Read",
    "Calendars.ReadWrite",
];
const CALENDAR_SHARED: &[&str] = &[
    "Calendars.Read.Shared",
    "Calendars.ReadWrite.Shared",
    "Calendars.Read",
    "Calendars.ReadWrite",
];
const CALENDAR_WRITE: &[&str] = &["Calendars.ReadWrite"];
const MEETINGS: &[&str] = &["OnlineMeetings.Read", "OnlineMeetings.ReadWrite"];
const TRANSCRIPTS: &[&str] = &["OnlineMeetingTranscript.Read.All"];
const RECORDINGS: &[&str] = &["OnlineMeetingRecording.Read.All"];
pub(super) const CHAT_READ: &[&str] = &["Chat.Read", "Chat.ReadWrite"];
const CHAT_SEND: &[&str] = &["ChatMessage.Send", "Chat.ReadWrite"];
const TEAMS: &[&str] = &["Team.ReadBasic.All"];
const CHANNELS: &[&str] = &["Channel.ReadBasic.All"];
const CHANNEL_READ: &[&str] = &["ChannelMessage.Read.All"];
const CHANNEL_SEND: &[&str] = &["ChannelMessage.Send"];
/// The user's own files, or more.
pub(super) const FILES_OWN: &[&str] = &[
    "Files.Read",
    "Files.ReadWrite",
    "Files.Read.All",
    "Files.ReadWrite.All",
    "Sites.Read.All",
    "Sites.ReadWrite.All",
];
/// Every file the user can open, which Microsoft Search needs.
pub(super) const FILES_ALL: &[&str] = &[
    "Files.Read.All",
    "Files.ReadWrite.All",
    "Sites.Read.All",
    "Sites.ReadWrite.All",
];
const SITES_READ: &[&str] = &["Sites.Read.All", "Sites.ReadWrite.All"];
const ME: &[&str] = &["User.Read"];
pub(super) const USERS: &[&str] = &["User.ReadBasic.All", "User.Read.All"];
pub(super) const PEOPLE: &[&str] = &["People.Read", "People.Read.All"];
const PEOPLE_OR_USERS: &[&str] = &[
    "People.Read",
    "People.Read.All",
    "User.ReadBasic.All",
    "User.Read.All",
];
const PRESENCE: &[&str] = &["Presence.Read", "Presence.Read.All"];
const CONTACTS: &[&str] = &["Contacts.Read", "Contacts.ReadWrite"];
const TASKS_READ: &[&str] = &["Tasks.Read", "Tasks.ReadWrite"];
const TASKS_WRITE: &[&str] = &["Tasks.ReadWrite"];
/// Mail, chats, events or files: what each of Microsoft Search's kinds needs.
pub(super) const SEARCH: &[&str] = &[
    "Mail.Read",
    "Mail.ReadWrite",
    "Chat.Read",
    "Chat.ReadWrite",
    "Calendars.Read",
    "Calendars.ReadWrite",
    "Files.Read.All",
    "Files.ReadWrite.All",
    "Sites.Read.All",
    "Sites.ReadWrite.All",
];

pub const SPECS: &[Spec] = &[
    read("search_mail", Area::Mail, MAIL_READ),
    read("list_mail", Area::Mail, MAIL_READ),
    read("get_mail", Area::Mail, MAIL_READ),
    read("get_attachment", Area::Mail, MAIL_READ),
    // Drafts stay in the user's Drafts folder until sent, so they need no
    // approval.
    read("create_draft", Area::Mail, MAIL_WRITE),
    read("reply_draft", Area::Mail, MAIL_WRITE),
    write("send_draft", Area::Mail, MAIL_SEND),
    write("send_mail", Area::Mail, MAIL_SEND),
    write("reply_mail", Area::Mail, MAIL_SEND),
    write("move_mail", Area::Mail, MAIL_WRITE),
    write("flag_mail", Area::Mail, MAIL_WRITE),
    read("list_events", Area::Calendar, CALENDAR_READ),
    read("get_event", Area::Calendar, CALENDAR_READ),
    read("find_meeting_times", Area::Calendar, CALENDAR_SHARED),
    read("get_schedule", Area::Calendar, CALENDAR_READ),
    write("create_event", Area::Calendar, CALENDAR_WRITE),
    write("update_event", Area::Calendar, CALENDAR_WRITE),
    write("respond_event", Area::Calendar, CALENDAR_WRITE),
    write("cancel_event", Area::Calendar, CALENDAR_WRITE),
    read("get_online_meeting", Area::Meetings, MEETINGS),
    read("list_transcripts", Area::Meetings, TRANSCRIPTS),
    read("get_transcript", Area::Meetings, TRANSCRIPTS),
    read("list_recordings", Area::Meetings, RECORDINGS),
    read("list_chats", Area::Chats, CHAT_READ),
    read("get_chat_messages", Area::Chats, CHAT_READ),
    write("send_chat_message", Area::Chats, CHAT_SEND),
    read("list_teams", Area::Channels, TEAMS),
    read("list_channels", Area::Channels, CHANNELS),
    read("get_channel_messages", Area::Channels, CHANNEL_READ),
    write("post_channel_message", Area::Channels, CHANNEL_SEND),
    write("reply_channel_message", Area::Channels, CHANNEL_SEND),
    read("search_files", Area::Files, FILES_OWN),
    read("list_recent_files", Area::Files, FILES_OWN),
    read("list_shared_files", Area::Files, SITES_READ),
    read("get_file", Area::Files, FILES_OWN),
    read("read_file", Area::Files, FILES_OWN),
    read("get_me", Area::People, ME),
    read("find_people", Area::People, PEOPLE_OR_USERS),
    read("get_user", Area::People, USERS),
    read("get_manager", Area::People, ME),
    read("get_direct_reports", Area::People, ME),
    read("get_presence", Area::People, PRESENCE),
    read("list_contacts", Area::People, CONTACTS),
    read("list_todo_lists", Area::Tasks, TASKS_READ),
    read("list_todo_tasks", Area::Tasks, TASKS_READ),
    write("create_todo_task", Area::Tasks, TASKS_WRITE),
    write("update_todo_task", Area::Tasks, TASKS_WRITE),
    read("list_planner_tasks", Area::Tasks, TASKS_READ),
    write("create_planner_task", Area::Tasks, TASKS_WRITE),
    read("m365_search", Area::Search, SEARCH),
];

/// Whether `granted` has any of `needs`; permissions that can't be told
/// (`None`, an unreadable token) let everything through, and Graph then
/// says what it refuses.
pub fn allows(needs: &[&str], granted: Option<&BTreeSet<String>>) -> bool {
    match granted {
        None => true,
        Some(granted) => needs
            .iter()
            .any(|need| granted.iter().any(|g| g.eq_ignore_ascii_case(need))),
    }
}

/// Whether the tool of `spec` can work with the permissions `granted`.
pub fn usable(spec: &Spec, granted: Option<&BTreeSet<String>>) -> bool {
    allows(spec.needs, granted)
}

/// The tools of `area`: those that work with `granted`, and those that
/// don't.
pub fn area_tools(area: Area, granted: Option<&BTreeSet<String>>) -> (Vec<Spec>, Vec<Spec>) {
    SPECS
        .iter()
        .copied()
        .filter(|s| s.area == area)
        .partition(|s| usable(s, granted))
}

/// The permission to ask an admin for so the tool of `spec` works: the
/// least that does, its first.
pub fn ask_for(spec: &Spec) -> &'static str {
    spec.needs[0]
}

/// The permissions to ask an admin for so that every tool of `areas`
/// works ([`ask_for`]), without duplicates, in tool order. Empty when
/// `granted` can't be told.
pub fn missing_for(
    areas: &BTreeSet<Area>,
    granted: Option<&BTreeSet<String>>,
) -> Vec<&'static str> {
    let mut missing: Vec<&'static str> = Vec::new();
    for spec in SPECS {
        if areas.contains(&spec.area) && !usable(spec, granted) {
            let need = ask_for(spec);
            if !missing.contains(&need) {
                missing.push(need);
            }
        }
    }
    missing
}

pub fn spec(name: &str) -> Option<Spec> {
    SPECS.iter().copied().find(|s| s.name == name)
}

/// Runs tool `name` with `args`. Must run on the tokio runtime.
pub async fn run(name: &str, args: Value) -> Result<Value, String> {
    let spec = spec(name).ok_or_else(|| format!("Unknown Microsoft 365 tool: {name}"))?;
    let area = spec.area;
    if !super::client::connected_areas().contains(&area) {
        return Err(format!(
            "{} isn't turned on for agents. The user can turn it on in Settings › Microsoft 365.",
            area.label()
        ));
    }
    if !super::client::allows(spec.needs) {
        return Err(format!(
            "The user's Microsoft 365 app isn't approved for {}, which {name} needs. An admin \
can approve it; the user finds the link in Girard's Settings › Microsoft 365.",
            ask_for(&spec)
        ));
    }
    let args = &args;
    match area {
        Area::Mail => mail::run(name, args).await,
        Area::Calendar => calendar::run(name, args).await,
        Area::Meetings => meetings::run(name, args).await,
        Area::Chats | Area::Channels => teams::run(name, args).await,
        Area::Files => files::run(name, args).await,
        Area::People => people::run(name, args).await,
        Area::Tasks => tasks::run(name, args).await,
        Area::Search => search::run(name, args).await,
    }
}

/// What the approval card shows for a write: a title, labelled facts and
/// the text to be sent, from the arguments alone.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WritePreview {
    pub title: String,
    pub fields: Vec<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

pub fn preview(name: &str, args: &Value) -> WritePreview {
    let s = |key: &str| opt_str(args, key).unwrap_or_default();
    let list = |key: &str| strings(args, key).join(", ");
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut add = |label: &str, value: String| {
        if !value.trim().is_empty() {
            fields.push((label.to_string(), value));
        }
    };
    let (title, body): (String, Option<String>) = match name {
        "send_mail" => {
            add("To", list("to"));
            add("Cc", list("cc"));
            add("Bcc", list("bcc"));
            add("Subject", s("subject"));
            // What is sent: the HTML body when there is one.
            let body = match opt_str(args, "body_html") {
                Some(html) => {
                    add("Format", "HTML (shown as text)".into());
                    Some(super::text::html_to_text(&html))
                }
                None => opt_str(args, "body"),
            };
            ("Send this email?".to_string(), body)
        }
        "send_draft" => {
            add("Draft", s("id"));
            ("Send this draft?".to_string(), None)
        }
        "reply_mail" => {
            add("Reply to", s("id"));
            add(
                "Recipients",
                if opt_bool(args, "reply_all").unwrap_or(false) {
                    "Everyone on the thread".into()
                } else {
                    "The sender".into()
                },
            );
            ("Send this reply?".to_string(), opt_str(args, "body"))
        }
        "move_mail" => {
            add("Message", s("id"));
            add("To folder", s("folder"));
            ("Move this email?".to_string(), None)
        }
        "flag_mail" => {
            add("Message", s("id"));
            add("Flag", s("flag"));
            if let Some(read) = opt_bool(args, "read") {
                add("Mark", if read { "Read" } else { "Unread" }.into());
            }
            ("Change this email's flag?".to_string(), None)
        }
        "create_event" => {
            add("Subject", s("subject"));
            add("Starts", s("start"));
            add("Ends", s("end"));
            add("Attendees", list("attendees"));
            add("Location", s("location"));
            if opt_bool(args, "online").unwrap_or(false) {
                add("Teams meeting", "Yes".into());
            }
            ("Create this event?".to_string(), opt_str(args, "body"))
        }
        "update_event" => {
            add("Event", s("id"));
            add("Subject", s("subject"));
            add("Starts", s("start"));
            add("Ends", s("end"));
            add("Location", s("location"));
            ("Change this event?".to_string(), opt_str(args, "body"))
        }
        "respond_event" => {
            add("Event", s("id"));
            add("Answer", s("response"));
            (
                "Answer this invitation?".to_string(),
                opt_str(args, "comment"),
            )
        }
        "cancel_event" => {
            add("Event", s("id"));
            (
                "Cancel this event for everyone?".to_string(),
                opt_str(args, "comment"),
            )
        }
        "send_chat_message" => {
            add("Chat", s("chat_id"));
            (
                "Send this Teams message?".to_string(),
                opt_str(args, "text"),
            )
        }
        "post_channel_message" => {
            add("Team", s("team_id"));
            add("Channel", s("channel_id"));
            add("Subject", s("subject"));
            ("Post in this channel?".to_string(), opt_str(args, "text"))
        }
        "reply_channel_message" => {
            add("Team", s("team_id"));
            add("Channel", s("channel_id"));
            add("Thread", s("message_id"));
            ("Reply in this channel?".to_string(), opt_str(args, "text"))
        }
        "create_todo_task" => {
            add("List", s("list_id"));
            add("Due", s("due"));
            (
                format!("Create the To Do task “{}”?", s("title")),
                opt_str(args, "body"),
            )
        }
        "update_todo_task" => {
            add("List", s("list_id"));
            add("Task", s("task_id"));
            add("Title", s("title"));
            add("Status", s("status"));
            add("Due", s("due"));
            ("Change this To Do task?".to_string(), None)
        }
        "create_planner_task" => {
            add("Plan", s("plan_id"));
            add("Bucket", s("bucket_id"));
            add("Due", s("due"));
            (format!("Create the Planner task “{}”?", s("title")), None)
        }
        _ => ("Change Microsoft 365?".to_string(), None),
    };
    WritePreview {
        title,
        fields,
        body,
    }
}

// MARK: Arguments

pub(super) fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

pub(super) fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    opt_str(args, key).ok_or_else(|| format!("`{key}` is required."))
}

pub(super) fn opt_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

/// A string list argument; a single string counts as one.
pub(super) fn strings(args: &Value, key: &str) -> Vec<String> {
    match args.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(Value::String(one)) if !one.trim().is_empty() => vec![one.trim().to_string()],
        _ => Vec::new(),
    }
}

/// How many results to ask for: `top`, within 1..=`max`.
pub(super) fn top(args: &Value, default: u64, max: u64) -> String {
    args.get("top")
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .clamp(1, max)
        .to_string()
}

/// A path segment from an id the agent passed, so it can't reach
/// another path.
pub(super) fn seg(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// An OData string literal.
pub(super) fn odata(text: &str) -> String {
    text.replace('\'', "''")
}

// MARK: Answers

/// A list answer: each of `value`'s items through `item`, and the link to
/// the next page when there is one.
pub(super) fn list(value: &Value, item: impl Fn(&Value) -> Value) -> Value {
    let items: Vec<Value> = value["value"]
        .as_array()
        .map(|items| items.iter().map(&item).collect())
        .unwrap_or_default();
    let mut answer = json!({ "count": items.len(), "items": items });
    if let Some(next) = value["@odata.nextLink"].as_str() {
        answer["next"] = next.into();
    }
    answer
}

/// The request for the first page at `path`, or the page `next` names.
pub(super) fn page<'a>(args: &'a Value, path: &'a str) -> Request<'a> {
    match args.get("next").and_then(Value::as_str) {
        Some(next) if !next.is_empty() => Request::follow(next),
        _ => Request::get(path),
    }
}

/// `value` with only `keys`, leaving out the empty ones.
pub(super) fn pick(value: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for key in keys {
        match &value[*key] {
            Value::Null => {}
            Value::String(s) if s.is_empty() => {}
            Value::Array(a) if a.is_empty() => {}
            v => {
                out.insert((*key).to_string(), v.clone());
            }
        }
    }
    Value::Object(out)
}

/// "Name <address>" of an `emailAddress` holder.
pub(super) fn address(value: &Value) -> String {
    let email = &value["emailAddress"];
    let name = email["name"].as_str().unwrap_or("");
    let address = email["address"].as_str().unwrap_or("");
    match (name, address) {
        ("", address) => address.to_string(),
        (name, "") => name.to_string(),
        (name, address) if name.eq_ignore_ascii_case(address) => address.to_string(),
        (name, address) => format!("{name} <{address}>"),
    }
}

pub(super) fn addresses(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|list| list.iter().map(address).collect())
        .unwrap_or_default()
}

/// Recipients for Graph from addresses.
pub(super) fn recipients(list: &[String]) -> Value {
    Value::Array(
        list.iter()
            .map(|address| json!({ "emailAddress": { "address": address } }))
            .collect(),
    )
}

/// A `dateTimeTimeZone` asked for in UTC, as ISO 8601 with `Z`.
pub(super) fn utc(value: &Value) -> Value {
    match value["dateTime"].as_str() {
        Some(at) => {
            let at = at.split('.').next().unwrap_or(at);
            match value["timeZone"].as_str() {
                Some("UTC") | None => format!("{at}Z").into(),
                Some(zone) => format!("{at} ({zone})").into(),
            }
        }
        None => Value::Null,
    }
}

/// A `dateTimeTimeZone` for `at` (ISO 8601; with an offset or `Z`, or
/// local to `zone`).
pub(super) fn date_time(at: &str, zone: Option<&str>) -> Value {
    match chrono::DateTime::parse_from_rfc3339(at) {
        Ok(at) => json!({
            "dateTime": at.with_timezone(&chrono::Utc).format("%Y-%m-%dT%H:%M:%S").to_string(),
            "timeZone": "UTC",
        }),
        Err(_) => json!({ "dateTime": at, "timeZone": zone.unwrap_or("UTC") }),
    }
}

/// Keeps a downloaded file where the agent can read it, and says where.
pub(super) fn save_download(name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim().trim_start_matches('.');
    let safe = if safe.is_empty() { "download" } else { safe };
    let dir = std::env::temp_dir()
        .join("girard-microsoft365")
        .join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't save the file: {e}"))?;
    let path = dir.join(safe);
    std::fs::write(&path, bytes).map_err(|e| format!("Couldn't save the file: {e}"))?;
    Ok(path)
}

/// Whether a file of this name and type reads as text.
pub(super) fn is_text(name: &str, content_type: Option<&str>) -> bool {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    // Office documents are zipped XML, and their types say "xml".
    let office = matches!(
        ext.as_str(),
        "docx" | "docm" | "dotx" | "xlsx" | "xlsm" | "pptx" | "pptm" | "odt" | "ods" | "odp"
    ) || content_type.is_some_and(|t| {
        t.contains("officedocument") || t.contains("opendocument") || t.contains("ms-")
    });
    if office {
        return false;
    }
    let mime = content_type
        .map(|t| {
            t.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    mime.starts_with("text/")
        || matches!(
            mime.as_str(),
            "application/json" | "application/xml" | "application/csv" | "application/x-yaml"
        )
        || mime.ends_with("+json")
        || mime.ends_with("+xml")
        || matches!(
            ext.as_str(),
            "txt"
                | "md"
                | "csv"
                | "tsv"
                | "json"
                | "xml"
                | "yaml"
                | "yml"
                | "log"
                | "html"
                | "htm"
                | "rs"
                | "py"
                | "js"
                | "ts"
                | "sql"
                | "ini"
                | "toml"
                | "vtt"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spec_is_unique() {
        let mut names: Vec<_> = SPECS.iter().map(|s| s.name).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), SPECS.len());
        assert!(spec("send_mail").unwrap().write);
        assert!(!spec("create_draft").unwrap().write);
    }

    /// What a shared app an admin approved for only some areas grants.
    fn partly_approved() -> BTreeSet<String> {
        [
            "User.Read",
            "User.ReadBasic.All",
            "Files.Read",
            "Files.ReadWrite",
            "Chat.Read",
            "Mail.Read",
            "OnlineMeetings.Read",
            "OnlineMeetingTranscript.Read.All",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn tools_follow_the_approved_permissions() {
        let granted = partly_approved();
        let usable_in = |area| -> Vec<&str> {
            area_tools(area, Some(&granted))
                .0
                .iter()
                .map(|s| s.name)
                .collect()
        };
        assert_eq!(
            usable_in(Area::Mail),
            ["search_mail", "list_mail", "get_mail", "get_attachment"]
        );
        assert!(usable_in(Area::Calendar).is_empty());
        assert!(usable_in(Area::Tasks).is_empty());
        assert_eq!(usable_in(Area::Chats), ["list_chats", "get_chat_messages"]);
        assert_eq!(
            usable_in(Area::Files),
            ["search_files", "list_recent_files", "get_file", "read_file"]
        );
        assert_eq!(
            usable_in(Area::People),
            [
                "get_me",
                "find_people",
                "get_user",
                "get_manager",
                "get_direct_reports"
            ]
        );
        assert_eq!(
            usable_in(Area::Meetings),
            ["get_online_meeting", "list_transcripts", "get_transcript"]
        );
        assert_eq!(usable_in(Area::Search), ["m365_search"]);
        // Case doesn't matter, and an unreadable token lets everything through.
        let lower: BTreeSet<String> = ["mail.send".to_string()].into();
        assert!(usable(&spec("send_mail").unwrap(), Some(&lower)));
        assert!(SPECS.iter().all(|s| usable(s, None)));
    }

    #[test]
    fn missing_permissions_are_the_least_that_work() {
        let granted = partly_approved();
        let areas = BTreeSet::from([Area::Mail, Area::Calendar, Area::Chats, Area::Tasks]);
        assert_eq!(
            missing_for(&areas, Some(&granted)),
            [
                "Mail.ReadWrite",
                "Mail.Send",
                "Calendars.ReadBasic",
                "Calendars.Read.Shared",
                "Calendars.ReadWrite",
                "ChatMessage.Send",
                "Tasks.Read",
                "Tasks.ReadWrite"
            ]
        );
        assert_eq!(
            ask_for(&spec("get_schedule").unwrap()),
            "Calendars.ReadBasic"
        );
        assert!(missing_for(&areas, None).is_empty());
        // Apps given the permissions setup lists keep every tool of the area.
        for spec in SPECS {
            let listed: BTreeSet<String> = spec
                .area
                .scopes()
                .iter()
                .map(|s| s.name.to_string())
                .collect();
            assert!(
                usable(spec, Some(&listed)) || spec.area == Area::Search || spec.needs == ME,
                "{} works with none of its area's permissions",
                spec.name
            );
        }
    }

    #[test]
    fn previews_show_what_is_sent() {
        let p = preview(
            "send_mail",
            &json!({ "to": ["martin@contoso.com"], "subject": "Pilot", "body": "Hi" }),
        );
        assert_eq!(p.title, "Send this email?");
        assert_eq!(
            p.fields,
            vec![
                ("To".to_string(), "martin@contoso.com".to_string()),
                ("Subject".into(), "Pilot".into())
            ]
        );
        assert_eq!(p.body.as_deref(), Some("Hi"));
        // The HTML body is what gets sent, so it is what shows.
        let p = preview(
            "send_mail",
            &json!({ "to": ["a@b.c"], "body": "Hi", "body_html": "<p>Secret plan</p>" }),
        );
        assert_eq!(p.body.as_deref(), Some("Secret plan"));
        assert_eq!(
            preview("create_todo_task", &json!({ "title": "Icons" })).title,
            "Create the To Do task “Icons”?"
        );
    }

    #[test]
    fn answers_are_trimmed() {
        let value = json!({
            "value": [{ "id": "1", "x": "" }],
            "@odata.nextLink": "https://graph.microsoft.com/v1.0/next",
        });
        let answer = list(&value, |v| pick(v, &["id", "x"]));
        assert_eq!(answer["items"], json!([{ "id": "1" }]));
        assert_eq!(answer["next"], "https://graph.microsoft.com/v1.0/next");
        assert_eq!(
            address(&json!({ "emailAddress": { "name": "Eva", "address": "eva@c.com" } })),
            "Eva <eva@c.com>"
        );
        assert_eq!(
            utc(&json!({ "dateTime": "2026-11-15T09:30:00.0000000", "timeZone": "UTC" })),
            "2026-11-15T09:30:00Z"
        );
        assert_eq!(
            date_time("2026-11-15T10:30:00+01:00", None)["dateTime"],
            "2026-11-15T09:30:00"
        );
        assert_eq!(seg("a/b"), "a%2Fb");
        let docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
        assert!(!is_text("report.docx", Some(docx)));
        assert!(!is_text("budget.xlsx", None));
        assert!(is_text("notes.md", None));
        assert!(is_text("feed", Some("application/atom+xml")));
        assert!(is_text("data", Some("text/plain; charset=utf-8")));
        assert_eq!(odata("O'Neil"), "O''Neil");
    }
}
