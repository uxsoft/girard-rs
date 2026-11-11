//! Home: the user's day at a glance. The Home brief agent reads Microsoft
//! 365 through Work IQ and publishes a [`Brief`] (today's calendar, what
//! needs the user, what to keep an eye on) with the `publish_home_brief`
//! tool; next to it is a to-do list only the user writes.

use std::path::PathBuf;

use anyhow::Result;
use chrono::{DateTime, Duration, Local, Utc};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store;

/// The Work IQ MCP server's id in `mcp.json`.
pub const WORKIQ_ID: &str = "workiq";
pub const WORKIQ_URL: &str = "https://workiq.svc.cloud.microsoft/mcp";
/// Work IQ's public Entra client and the loopback port its redirect is
/// registered on (from microsoft/work-iq's plugin config).
pub const WORKIQ_CLIENT_ID: &str = "ba081686-5d24-4bc6-a0d6-d034ecffed87";
pub const WORKIQ_REDIRECT_PORT: u16 = 12798;
/// What a tenant admin reads to approve Work IQ.
pub const WORKIQ_ADMIN_URL: &str =
    "https://github.com/microsoft/work-iq/blob/main/ADMIN-INSTRUCTIONS.md";
/// Weekdays, every hour from 7:00 to 18:00.
pub const SCHEDULE: &str = "0 7-18 * * 1-5";
/// A brief older than this reads as stale.
const STALE_AFTER_HOURS: i64 = 2;
/// Done to-dos are kept this long, then dropped.
const KEEP_DONE_DAYS: i64 = 7;

const MAX_EVENTS: usize = 40;
const MAX_NEEDS_YOU: usize = 8;
const MAX_WATCH: usize = 6;

/// Home's state in `settings.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct HomeSettings {
    /// Home fills the main pane.
    #[serde(default)]
    pub open: bool,
    /// The automation that writes the brief, once Home is set up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<String>,
    /// The agent Home made for the brief, by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

/// What the agent publishes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Brief {
    #[serde(default)]
    pub status: BriefStatus,
    /// Why the agent couldn't read Microsoft 365, when it couldn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// One sentence on what matters most today.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headline: Option<String>,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub needs_you: Vec<NeedsYou>,
    #[serde(default)]
    pub watch: Vec<Watch>,
    /// Newsletters and notifications the agent left out.
    #[serde(default)]
    pub skipped: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BriefStatus {
    #[default]
    Ok,
    Error,
}

/// A calendar event today.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub title: String,
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default)]
    pub cancelled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
    /// The online meeting's join link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_url: Option<String>,
    /// Who attends, shortened: "Petra, Martin +4".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub people: Option<String>,
    /// What to read or do before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prep: Option<String>,
}

/// Something in mail, Teams or a meeting that waits for the user.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NeedsYou {
    /// Stable across runs (the message id), so a copied to-do stays matched.
    pub id: String,
    pub source: Source,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// When the message came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<DateTime<Utc>>,
    /// A short quote of the ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    /// When it's needed, in words: "before 10:30", "Friday".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    /// The message in Outlook or Teams.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Email,
    Teams,
    Meeting,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Email => "Email",
            Source::Teams => "Teams",
            Source::Meeting => "Meeting",
        }
    }

    /// The app its link opens in.
    pub fn app(self) -> &'static str {
        match self {
            Source::Email => "Outlook",
            Source::Teams | Source::Meeting => "Teams",
        }
    }
}

/// Something simmering that doesn't need an answer yet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Watch {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
}

/// A brief as Girard keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedBrief {
    /// When Girard got it; never the agent's word.
    pub published_at: DateTime<Utc>,
    #[serde(flatten)]
    pub brief: Brief,
}

impl SavedBrief {
    pub fn stale(&self, now: DateTime<Utc>) -> bool {
        now - self.published_at > Duration::hours(STALE_AFTER_HOURS)
    }
}

/// `input` as a brief, trimmed and checked; the error tells the agent what
/// to fix.
pub fn parse_brief(input: serde_json::Value) -> Result<Brief, String> {
    let mut brief: Brief = serde_json::from_value(input)
        .map_err(|e| format!("The brief doesn't match the schema: {e}"))?;
    let text = |field: &str, value: &mut String, max: usize| -> Result<(), String> {
        *value = value.trim().to_string();
        if value.is_empty() {
            return Err(format!("{field} is empty."));
        }
        if value.chars().count() > max {
            return Err(format!("{field} is longer than {max} characters."));
        }
        Ok(())
    };
    let optional = |field: &str, value: &mut Option<String>, max: usize| -> Result<(), String> {
        if let Some(v) = value {
            *v = v.trim().to_string();
            if v.is_empty() {
                *value = None;
            } else if v.chars().count() > max {
                return Err(format!("{field} is longer than {max} characters."));
            }
        }
        Ok(())
    };
    let link = |field: &str, value: &mut Option<String>| -> Result<(), String> {
        optional(field, value, 2000)?;
        if let Some(v) = value
            && !v.starts_with("https://")
        {
            return Err(format!(
                "{field} must be an https:// link that Work IQ returned."
            ));
        }
        Ok(())
    };
    optional("error", &mut brief.error, 1000)?;
    optional("headline", &mut brief.headline, 300)?;
    if brief.status == BriefStatus::Error && brief.error.is_none() {
        return Err("A brief with status \"error\" needs the error message.".into());
    }
    for (list, len, max) in [
        ("events", brief.events.len(), MAX_EVENTS),
        ("needs_you", brief.needs_you.len(), MAX_NEEDS_YOU),
        ("watch", brief.watch.len(), MAX_WATCH),
    ] {
        if len > max {
            return Err(format!("{list} has {len} items; keep it to {max}."));
        }
    }
    for (i, e) in brief.events.iter_mut().enumerate() {
        let at = |f: &str| format!("events[{i}].{f}");
        text(&at("id"), &mut e.id, 400)?;
        text(&at("title"), &mut e.title, 200)?;
        if e.end < e.start {
            return Err(format!("{} ends before it starts.", at("end")));
        }
        optional(&at("location"), &mut e.location, 200)?;
        optional(&at("people"), &mut e.people, 200)?;
        optional(&at("prep"), &mut e.prep, 300)?;
        link(&at("join_url"), &mut e.join_url)?;
    }
    brief.events.sort_by_key(|e| (e.start, e.end));
    for (i, n) in brief.needs_you.iter_mut().enumerate() {
        let at = |f: &str| format!("needs_you[{i}].{f}");
        text(&at("id"), &mut n.id, 400)?;
        text(&at("title"), &mut n.title, 200)?;
        optional(&at("from"), &mut n.from, 120)?;
        optional(&at("quote"), &mut n.quote, 400)?;
        optional(&at("due"), &mut n.due, 60)?;
        link(&at("link"), &mut n.link)?;
    }
    let mut ids: Vec<&str> = brief.needs_you.iter().map(|n| n.id.as_str()).collect();
    ids.sort_unstable();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return Err("needs_you ids must be unique.".into());
    }
    for (i, w) in brief.watch.iter_mut().enumerate() {
        text(&format!("watch[{i}].text"), &mut w.text, 300)?;
    }
    Ok(brief)
}

/// A to-do the user wrote, or copied from the brief.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Todo {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<DateTime<Utc>>,
    /// The brief item it was copied from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<TodoSource>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TodoSource {
    /// [`NeedsYou::id`].
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

impl store::Keyed for Todo {
    fn key(&self) -> &str {
        &self.id
    }
}

fn dir() -> PathBuf {
    store::data_dir().join("home")
}

/// The brief and the to-do list, saved after each change.
pub struct HomeStore {
    /// Where the brief and the to-dos are saved.
    dir: PathBuf,
    brief: Option<SavedBrief>,
    todos: store::JsonList<Todo>,
}

impl HomeStore {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self::load(dir())
    }

    fn load(dir: PathBuf) -> Self {
        let brief = store::read_json(&dir.join("brief.json"));
        let mut todos = store::JsonList::load(dir.join("todos.json"), "todos", "to-dos");
        let old = Utc::now() - Duration::days(KEEP_DONE_DAYS);
        todos
            .remove_where(|t: &Todo| t.done && t.done_at.is_some_and(|at| at < old))
            .ok();
        Self { dir, brief, todos }
    }

    pub fn brief(&self) -> Option<&SavedBrief> {
        self.brief.as_ref()
    }

    /// Saves `brief` as the current one.
    pub fn publish(&mut self, brief: Brief, cx: &mut Context<Self>) -> Result<()> {
        let saved = SavedBrief {
            published_at: Utc::now(),
            brief,
        };
        store::write_json(&self.dir.join("brief.json"), &saved)?;
        self.brief = Some(saved);
        cx.notify();
        Ok(())
    }

    pub fn todos(&self) -> &[Todo] {
        self.todos.all()
    }

    /// Why the to-do list couldn't be read, if it couldn't.
    pub fn load_error(&self) -> Option<&str> {
        self.todos.load_error()
    }

    /// Whether a to-do was copied from brief item `item_id`.
    pub fn has_todo_for(&self, item_id: &str) -> bool {
        self.todos
            .all()
            .iter()
            .any(|t| t.source.as_ref().is_some_and(|s| s.item_id == item_id))
    }

    pub fn add(
        &mut self,
        text: &str,
        source: Option<TodoSource>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        self.todos.add(Todo {
            id: uuid::Uuid::new_v4().to_string(),
            text: text.to_string(),
            done: false,
            created_at: Utc::now(),
            done_at: None,
            source,
        })?;
        cx.notify();
        Ok(())
    }

    pub fn toggle(&mut self, id: &str, cx: &mut Context<Self>) -> Result<()> {
        let Some(mut todo) = self.todos.get(id).cloned() else {
            return Ok(());
        };
        todo.done = !todo.done;
        todo.done_at = todo.done.then(Utc::now);
        self.todos.replace(todo)?;
        cx.notify();
        Ok(())
    }

    pub fn edit(&mut self, id: &str, text: &str, cx: &mut Context<Self>) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return self.remove(id, cx);
        }
        let Some(mut todo) = self.todos.get(id).cloned() else {
            return Ok(());
        };
        todo.text = text.to_string();
        self.todos.replace(todo)?;
        cx.notify();
        Ok(())
    }

    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) -> Result<()> {
        self.todos.remove(id)?;
        cx.notify();
        Ok(())
    }
}

/// Whether `at` falls on the user's today.
pub fn is_today(at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    at.with_timezone(&Local).date_naive() == now.with_timezone(&Local).date_naive()
}

/// What the Home brief agent is asked on every run; the run message gives
/// the local date, time and UTC offset.
pub const INSTRUCTIONS: &str = r#"Write the user's Home brief for Girard from Microsoft 365, using the Work IQ MCP server, then publish it with Girard's `publish_home_brief` tool. Only read: never send, reply, accept, delete or change anything.

Work IQ tools: read the tool list Work IQ actually offers and use those names; never guess. Use the entity tool `fetch` for exact reads and Work IQ's semantic retrieval for open-ended evidence. Do not use `ask` delegation.

1. Calendar for today. Take today's date, time and UTC offset from the run message. Compute the local midnight at the start and end of today in the user's time zone, each with its own UTC offset, and URL-encode each value once. Fetch:
   /me/calendarView?startDateTime={start}&endDateTime={end}&$select=id,subject,start,end,organizer,attendees,isAllDay,isCancelled,location,onlineMeeting,webLink&$top=50
   Follow @odata.nextLink. Convert every time to an instant with its offset. For each event write: id, title, start, end, all_day, cancelled, location, join_url (onlineMeeting.joinUrl), and people, which is a short attendee summary like "Petra, Martin +4".
2. Mail from the last 24 hours. Fetch:
   /me/messages?$filter=receivedDateTime ge {now minus 24h, UTC}&$select=id,subject,from,receivedDateTime,isRead,importance,flag,bodyPreview,webLink&$top=50
   Follow @odata.nextLink.
3. Teams: use semantic retrieval for chats and channel messages from the last 24 hours that mention the user or ask the user for something.
4. Meeting prep: for each meeting still ahead today, retrieve related mail or files by its subject and attendees. Set the event's `prep` to one short sentence when something real turns up, and leave it out otherwise.

Triage:
- needs_you holds at most 5 items, most urgent first. Include only what waits on the user: direct asks, approvals, questions to the user by name, deadlines today or this week, and replies the user owes. Each item has:
  - id: the message id, so it stays the same across runs
  - source: email, teams or meeting
  - title: an imperative of under 10 words, like "Approve the Q4 budget split"
  - from: the sender's display name
  - at: when it arrived
  - quote: up to 25 words quoted from the ask
  - due: in words, like "before 10:30" or "Friday", when one is known
  - link: the webLink Work IQ returned
- watch holds at most 4 items: things to keep an eye on that don't need an answer yet, such as recurring failures, escalations or overdue invoices. Each is one sentence.
- skipped is the number of newsletters, notifications and automated mail you left out.
- headline is one sentence on what matters most today.
- Use only links Work IQ returned. Never build or invent a URL. Names are display names, never ids or addresses.

Call `publish_home_brief` exactly once at the end. If Work IQ fails (sign-in, consent, an outage), publish with status "error" and the error message instead of retrying more than twice. Then end with one line saying what you published."#;

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};
    use gpui_kit::{AppContext as _, TestAppContext};
    use serde_json::json;

    use super::{HomeStore, Source, TodoSource, parse_brief};
    use crate::store;

    fn event(start: &str, end: &str) -> serde_json::Value {
        json!({ "id": "e", "title": " Standup ", "start": start, "end": end })
    }

    #[test]
    fn parses_trims_and_sorts_a_brief() {
        let brief = parse_brief(json!({
            "headline": "  Budget first.  ",
            "events": [
                event("2026-11-11T15:30:00+01:00", "2026-11-11T16:30:00+01:00"),
                event("2026-11-11T09:00:00+01:00", "2026-11-11T09:15:00+01:00"),
            ],
            "needs_you": [{
                "id": "m1", "source": "email", "title": "Approve the split",
                "link": "https://outlook.office.com/mail/m1", "quote": " "
            }],
            "watch": [{ "text": "Nightly build failing", "source": "teams" }],
            "skipped": 14,
            "unknown": true
        }))
        .unwrap();
        assert_eq!(brief.headline.as_deref(), Some("Budget first."));
        assert_eq!(brief.events[0].title, "Standup");
        assert_eq!(
            brief.events[0].start.to_rfc3339(),
            "2026-11-11T08:00:00+00:00"
        );
        assert_eq!(brief.needs_you[0].quote, None);
        assert_eq!(brief.needs_you[0].source, Source::Email);
        assert_eq!(brief.skipped, 14);
    }

    #[test]
    fn refuses_what_would_mislead() {
        let refused = |input: serde_json::Value| parse_brief(input).unwrap_err();
        assert!(refused(json!({ "status": "error" })).contains("error message"));
        assert!(
            refused(json!({ "needs_you": [{
                "id": "m", "source": "email", "title": "x", "link": "javascript:alert(1)"
            }]}))
            .contains("https://")
        );
        assert!(
            refused(json!({ "events": [event("2026-11-11T10:00:00Z", "2026-11-11T09:00:00Z")] }))
                .contains("ends before")
        );
        let item = json!({ "id": "same", "source": "teams", "title": "x" });
        assert!(refused(json!({ "needs_you": [item.clone(), item] })).contains("unique"));
        let many: Vec<_> = (0..9)
            .map(|i| json!({ "id": i.to_string(), "source": "email", "title": "x" }))
            .collect();
        assert!(refused(json!({ "needs_you": many })).contains("keep it to 8"));
        assert!(refused(json!({ "events": "none" })).contains("schema"));
    }

    #[gpui_kit::test]
    fn keeps_todos_and_drops_old_done_ones(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(dir.path().to_path_buf());
        let home = cx.new(|_| HomeStore::load(dir.path().join("home")));
        home.update(cx, |h, cx| {
            h.add("  Call the accountant ", None, cx).unwrap();
            h.add("   ", None, cx).unwrap();
            let source = TodoSource {
                item_id: "m1".into(),
                link: None,
            };
            h.add("Reply to Petra", Some(source), cx).unwrap();
            assert_eq!(h.todos().len(), 2);
            assert_eq!(h.todos()[0].text, "Call the accountant");
            assert!(h.has_todo_for("m1") && !h.has_todo_for("m2"));
            let id = h.todos()[0].id.clone();
            h.toggle(&id, cx).unwrap();
            assert!(h.todos()[0].done && h.todos()[0].done_at.is_some());
            h.edit(&id, "Call the accountant about VAT", cx).unwrap();
            assert_eq!(h.todos()[0].text, "Call the accountant about VAT");
        });
        // A to-do done long ago is dropped on the next start.
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("home/todos.json")).unwrap())
                .unwrap();
        saved["todos"][0]["done_at"] = json!("2020-01-01T00:00:00Z");
        std::fs::write(dir.path().join("home/todos.json"), saved.to_string()).unwrap();
        let reloaded = cx.new(|_| HomeStore::load(dir.path().join("home")));
        reloaded.read_with(cx, |h, _| {
            assert_eq!(h.todos().len(), 1);
            assert_eq!(h.todos()[0].text, "Reply to Petra");
        });
    }

    #[gpui_kit::test]
    fn publishes_a_brief_that_survives_a_restart(cx: &mut TestAppContext) {
        // Saved where it was loaded from, whatever the data directory is.
        let dir = tempfile::tempdir().unwrap();
        let home = cx.new(|_| HomeStore::load(dir.path().join("home")));
        let brief = parse_brief(json!({ "headline": "Calm day." })).unwrap();
        home.update(cx, |h, cx| h.publish(brief.clone(), cx))
            .unwrap();
        let reloaded = cx.new(|_| HomeStore::load(dir.path().join("home")));
        reloaded.read_with(cx, |h, _| {
            let saved = h.brief().unwrap();
            assert_eq!(saved.brief, brief);
            assert!(!saved.stale(Utc::now()));
            assert!(saved.stale(Utc::now() + Duration::hours(3)));
        });
    }
}
