//! Wake-up calls: messages agents schedule to themselves for later, kept on
//! this machine and delivered by the workspace once they fall due.

use std::path::PathBuf;

use anyhow::Result;
use chrono::{DateTime, Duration, Local, LocalResult, NaiveDateTime, TimeZone, Utc};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store;

const FILE: &str = "wakeups.json";
/// Most wake-up calls a session may have pending.
pub const MAX_PER_SESSION: usize = 20;
/// Furthest ahead a wake-up call may be scheduled.
pub const MAX_AHEAD_DAYS: i64 = 366;
/// How late a delivery may be before the message says so.
const LATE_AFTER_MINUTES: i64 = 5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wakeup {
    pub id: String,
    pub session_id: String,
    pub due_at: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    /// The note the agent left for itself.
    pub message: String,
}

impl store::Keyed for Wakeup {
    fn key(&self) -> &str {
        &self.id
    }
}

/// The pending wake-up calls of every session, saved after each change.
pub struct WakeupStore {
    list: store::JsonList<Wakeup>,
}

impl WakeupStore {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self::load(store::data_dir().join(FILE))
    }

    fn load(path: PathBuf) -> Self {
        Self {
            list: store::JsonList::load(path, "wakeups", "wake-up calls"),
        }
    }

    /// Adds `wakeup` if it can be saved, so it is never only in memory.
    pub fn add(&mut self, wakeup: Wakeup, cx: &mut Context<Self>) -> Result<()> {
        self.list.add(wakeup)?;
        cx.notify();
        Ok(())
    }

    /// Puts back wake-up calls taken out to deliver, if they can be saved.
    pub fn restore(&mut self, wakeups: Vec<Wakeup>, cx: &mut Context<Self>) -> Result<()> {
        self.list.add_all(wakeups)?;
        cx.notify();
        Ok(())
    }

    /// Removes wake-up call `id` if that can be saved, so it never comes
    /// back after a restart.
    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) -> Result<Option<Wakeup>> {
        let removed = self.list.remove(id)?;
        if removed.is_some() {
            cx.notify();
        }
        Ok(removed)
    }

    /// Drops every wake-up call matching `drop` if that can be saved; saves
    /// only if one went.
    pub fn remove_where(
        &mut self,
        drop: impl Fn(&Wakeup) -> bool,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !self.list.remove_where(drop)?.is_empty() {
            cx.notify();
        }
        Ok(())
    }

    pub fn remove_for_session(&mut self, session_id: &str, cx: &mut Context<Self>) -> Result<()> {
        self.remove_where(|w| w.session_id == session_id, cx)
    }

    /// Why wakeups.json couldn't be read, if it couldn't.
    pub fn load_error(&self) -> Option<&str> {
        self.list.load_error()
    }

    pub fn all(&self) -> &[Wakeup] {
        self.list.all()
    }

    pub fn get(&self, id: &str) -> Option<&Wakeup> {
        self.list.get(id)
    }

    /// The session's wake-up calls, soonest first.
    pub fn for_session(&self, session_id: &str) -> Vec<Wakeup> {
        let mut list: Vec<Wakeup> = self
            .all()
            .iter()
            .filter(|w| w.session_id == session_id)
            .cloned()
            .collect();
        list.sort_by_key(|w| w.due_at);
        list
    }
}

/// The wake-up calls due at `now`, soonest first, grouped by session in
/// order of their first. `retry_at` holds back ones that failed recently.
pub fn due_by_session(
    wakeups: &[Wakeup],
    now: DateTime<Utc>,
    retry_at: impl Fn(&str) -> Option<DateTime<Utc>>,
) -> Vec<(String, Vec<Wakeup>)> {
    let mut due: Vec<&Wakeup> = wakeups
        .iter()
        .filter(|w| w.due_at <= now && retry_at(&w.id).is_none_or(|at| at <= now))
        .collect();
    due.sort_by_key(|w| w.due_at);
    let mut groups: Vec<(String, Vec<Wakeup>)> = Vec::new();
    for w in due {
        match groups
            .iter_mut()
            .find(|(session, _)| *session == w.session_id)
        {
            Some((_, list)) => list.push(w.clone()),
            None => groups.push((w.session_id.clone(), vec![w.clone()])),
        }
    }
    groups
}

/// When a wake-up call asked for with `at` or `in_minutes` (exactly one) is
/// due. `at` is RFC 3339, or a date and time without offset read in `tz`.
pub fn resolve_due<Tz: TimeZone>(
    at: Option<&str>,
    in_minutes: Option<u64>,
    now: DateTime<Utc>,
    tz: &Tz,
) -> Result<DateTime<Utc>, String> {
    let due = match (at, in_minutes) {
        (Some(_), Some(_)) => return Err("Give either `at` or `in_minutes`, not both.".into()),
        (None, None) => return Err("Give `at` or `in_minutes`.".into()),
        (None, Some(minutes)) => {
            let minutes = i64::try_from(minutes).unwrap_or(i64::MAX);
            if minutes > MAX_AHEAD_DAYS * 24 * 60 {
                return Err(format!(
                    "`in_minutes` can be at most {MAX_AHEAD_DAYS} days."
                ));
            }
            now + Duration::minutes(minutes)
        }
        (Some(at), None) => parse_at(at.trim(), tz)?,
    };
    if due < now + Duration::minutes(1) {
        return Err("The wake-up call must be at least a minute from now.".into());
    }
    if due > now + Duration::days(MAX_AHEAD_DAYS) {
        return Err(format!(
            "The wake-up call can be at most {MAX_AHEAD_DAYS} days from now."
        ));
    }
    Ok(due)
}

fn parse_at<Tz: TimeZone>(at: &str, tz: &Tz) -> Result<DateTime<Utc>, String> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(at) {
        return Ok(dt.with_timezone(&Utc));
    }
    let naive = [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(at, format).ok())
    .ok_or_else(|| {
        format!("Cannot read `at` \"{at}\". Use a date and time like 2026-10-10T09:00.")
    })?;
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Ok(dt.with_timezone(&Utc)),
        // A clock turned back: take the first of the two moments.
        LocalResult::Ambiguous(first, _) => Ok(first.with_timezone(&Utc)),
        LocalResult::None => Err(format!(
            "{at} doesn't exist in the user's time zone (the clocks skip it). Pick another time."
        )),
    }
}

/// `at` in the user's time zone, like "Sat 10 Oct 2026, 09:00".
pub fn format_local(at: DateTime<Utc>) -> String {
    format_in(at, &Local)
}

fn format_in<Tz: TimeZone>(at: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    at.with_timezone(tz)
        .format("%a %-d %b %Y, %H:%M")
        .to_string()
}

/// `at` in the user's time zone as RFC 3339, for agents.
pub fn rfc3339_local(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local)
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

/// The current time and UTC offset, for the tools' instructions.
pub fn now_description() -> String {
    let now = Local::now();
    format!(
        "{} (UTC{})",
        now.format("%a %-d %b %Y, %H:%M"),
        now.format("%:z")
    )
}

/// What the agent receives when `wakeups` (all of one session) fall due.
pub fn wakeup_body(wakeups: &[Wakeup], now: DateTime<Utc>) -> String {
    wakeup_body_in(wakeups, now, &Local)
}

fn wakeup_body_in<Tz: TimeZone>(wakeups: &[Wakeup], now: DateTime<Utc>, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let late = |w: &Wakeup| now - w.due_at > Duration::minutes(LATE_AFTER_MINUTES);
    let late_note = format!(
        " (it is now {}; Girard wasn't running at the scheduled time)",
        format_in(now, tz)
    );
    let mut text = String::new();
    if let [w] = wakeups {
        text.push_str(&format!(
            "This is the wake-up call you scheduled on {} for {}{}. Your note:\n\n{}\n\n",
            format_in(w.created_at, tz),
            format_in(w.due_at, tz),
            if late(w) { late_note.as_str() } else { "" },
            w.message
        ));
        text.push_str(
            "Continue that work. If you still need to wait, schedule another wake-up call with \
schedule_wakeup.",
        );
        return text;
    }
    text.push_str(&format!(
        "These are {} wake-up calls you scheduled{}.",
        wakeups.len(),
        if wakeups.iter().any(late) {
            late_note.as_str()
        } else {
            ""
        }
    ));
    for (n, w) in wakeups.iter().enumerate() {
        text.push_str(&format!(
            "\n\n{}. Scheduled on {} for {}. Your note:\n\n{}",
            n + 1,
            format_in(w.created_at, tz),
            format_in(w.due_at, tz),
            w.message
        ));
    }
    text.push_str(
        "\n\nContinue that work. If you still need to wait, schedule another wake-up call with \
schedule_wakeup.",
    );
    text
}

/// Failed attempts at something due (a wake-up call's delivery, an
/// automation's run) and when to try again.
#[derive(Default)]
pub struct Retry {
    pub attempts: u32,
    pub next_try: Option<DateTime<Utc>>,
    /// The user was told it keeps failing.
    pub notified: bool,
}

impl Retry {
    /// Records a failed attempt at `now`, returning how many failed so far.
    pub fn failed(&mut self, now: DateTime<Utc>) -> u32 {
        self.attempts += 1;
        self.next_try = Some(now + retry_delay(self.attempts));
        self.attempts
    }
}

/// How long to wait before delivering again after `attempts` failures.
pub fn retry_delay(attempts: u32) -> Duration {
    match attempts {
        0 | 1 => Duration::seconds(15),
        2 => Duration::minutes(1),
        _ => Duration::minutes(5),
    }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn wakeup(id: &str, created: &str, due: &str, message: &str) -> Wakeup {
        Wakeup {
            id: id.into(),
            session_id: "s".into(),
            due_at: utc(due),
            created_at: utc(created),
            message: message.into(),
        }
    }

    #[::core::prelude::v1::test]
    fn resolves_absolute_local_and_relative_times() {
        let now = utc("2026-10-09T12:00:00Z");
        let prague = FixedOffset::east_opt(2 * 3600).unwrap();
        assert_eq!(
            resolve_due(Some("2026-10-10T09:00:00+02:00"), None, now, &prague),
            Ok(utc("2026-10-10T07:00:00Z"))
        );
        assert_eq!(
            resolve_due(Some("2026-10-10T09:00"), None, now, &prague),
            Ok(utc("2026-10-10T07:00:00Z"))
        );
        assert_eq!(
            resolve_due(Some(" 2026-10-10 09:30 "), None, now, &prague),
            Ok(utc("2026-10-10T07:30:00Z"))
        );
        assert_eq!(
            resolve_due(None, Some(90), now, &prague),
            Ok(utc("2026-10-09T13:30:00Z"))
        );
    }

    #[::core::prelude::v1::test]
    fn rejects_bad_requests() {
        let now = utc("2026-10-09T12:00:00Z");
        let tz = Utc;
        assert!(resolve_due(Some("2026-10-10T09:00"), Some(5), now, &tz).is_err());
        assert!(resolve_due(None, None, now, &tz).is_err());
        assert!(resolve_due(Some("tomorrow morning"), None, now, &tz).is_err());
        assert!(resolve_due(Some("2026-10-09T11:00"), None, now, &tz).is_err());
        assert!(resolve_due(None, Some(0), now, &tz).is_err());
        assert!(resolve_due(Some("2027-12-01T09:00"), None, now, &tz).is_err());
        assert!(resolve_due(None, Some(u64::MAX), now, &tz).is_err());
        assert!(resolve_due(None, Some(1), now, &tz).is_ok());
    }

    #[::core::prelude::v1::test]
    fn rejects_a_time_the_clocks_skip() {
        // Not every platform ships time zone data; build the gap by hand.
        #[derive(Clone)]
        struct Gap;
        impl TimeZone for Gap {
            type Offset = FixedOffset;
            fn from_offset(_: &FixedOffset) -> Self {
                Gap
            }
            fn offset_from_local_date(&self, _: &chrono::NaiveDate) -> LocalResult<FixedOffset> {
                LocalResult::None
            }
            fn offset_from_local_datetime(&self, _: &NaiveDateTime) -> LocalResult<FixedOffset> {
                LocalResult::None
            }
            fn offset_from_utc_date(&self, _: &chrono::NaiveDate) -> FixedOffset {
                FixedOffset::east_opt(0).unwrap()
            }
            fn offset_from_utc_datetime(&self, _: &NaiveDateTime) -> FixedOffset {
                FixedOffset::east_opt(0).unwrap()
            }
        }
        let now = utc("2026-03-28T12:00:00Z");
        let err = resolve_due(Some("2026-03-29T02:30"), None, now, &Gap).unwrap_err();
        assert!(err.contains("doesn't exist"), "{err}");
    }

    #[::core::prelude::v1::test]
    fn body_names_the_times_and_lateness() {
        let tz = Utc;
        let w = wakeup(
            "a",
            "2026-10-09T14:02:00Z",
            "2026-10-10T09:00:00Z",
            "Check whether Jane is in HR.",
        );
        let on_time = wakeup_body_in(std::slice::from_ref(&w), utc("2026-10-10T09:00:20Z"), &tz);
        assert!(on_time.contains("scheduled on Fri 9 Oct 2026, 14:02 for Sat 10 Oct 2026, 09:00."));
        assert!(on_time.contains("Check whether Jane is in HR."));
        assert!(!on_time.contains("wasn't running"));
        let late = wakeup_body_in(std::slice::from_ref(&w), utc("2026-10-10T11:47:00Z"), &tz);
        assert!(late.contains("it is now Sat 10 Oct 2026, 11:47; Girard wasn't running"));

        let other = wakeup(
            "b",
            "2026-10-09T15:00:00Z",
            "2026-10-10T09:01:00Z",
            "Second.",
        );
        let both = wakeup_body_in(&[w, other], utc("2026-10-10T09:02:00Z"), &tz);
        assert!(both.starts_with("These are 2 wake-up calls you scheduled."));
        assert!(both.contains("1. Scheduled on") && both.contains("2. Scheduled on"));
        assert!(both.contains("Second.") && both.contains("schedule_wakeup"));
    }

    #[::core::prelude::v1::test]
    fn groups_due_calls_by_session() {
        let mut later = wakeup("c", "2026-10-09T10:00:00Z", "2026-10-10T09:05:00Z", "c");
        later.session_id = "t".into();
        let mut held = wakeup("d", "2026-10-09T10:00:00Z", "2026-10-10T08:00:00Z", "d");
        held.session_id = "u".into();
        let all = [
            wakeup("b", "2026-10-09T10:00:00Z", "2026-10-10T09:02:00Z", "b"),
            later,
            wakeup("a", "2026-10-09T10:00:00Z", "2026-10-10T09:01:00Z", "a"),
            wakeup(
                "future",
                "2026-10-09T10:00:00Z",
                "2026-10-11T09:00:00Z",
                "f",
            ),
            held,
        ];
        let now = utc("2026-10-10T09:10:00Z");
        let retry = |id: &str| (id == "d").then(|| utc("2026-10-10T09:11:00Z"));
        let groups = due_by_session(&all, now, retry);
        let ids: Vec<(&str, Vec<&str>)> = groups
            .iter()
            .map(|(s, list)| (s.as_str(), list.iter().map(|w| w.id.as_str()).collect()))
            .collect();
        assert_eq!(ids, [("s", vec!["a", "b"]), ("t", vec!["c"])]);
        let after_retry = due_by_session(&all, utc("2026-10-10T09:12:00Z"), retry);
        assert_eq!(after_retry[0].0, "u");
    }

    #[::core::prelude::v1::test]
    fn retries_back_off() {
        assert_eq!(retry_delay(1), Duration::seconds(15));
        assert_eq!(retry_delay(2), Duration::minutes(1));
        assert_eq!(retry_delay(9), Duration::minutes(5));
    }

    #[::core::prelude::v1::test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = WakeupStore::load(path.clone());
        assert!(store.all().is_empty());
        let w = wakeup("a", "2026-10-09T14:02:00Z", "2026-10-10T09:00:00Z", "Note");
        store.list.add(w.clone()).unwrap();
        assert_eq!(
            WakeupStore::load(path.clone()).all(),
            std::slice::from_ref(&w)
        );
        let saved: serde_json::Value = store::read_json(&path).unwrap();
        assert_eq!(saved["wakeups"][0]["id"], "a");
        std::fs::write(&path, b"not json").unwrap();
        let mut broken = WakeupStore::load(path.clone());
        assert!(broken.all().is_empty());
        assert!(broken.load_error().is_some());
        let bad = dir.path().join(format!("{FILE}.bad"));
        assert_eq!(std::fs::read(bad).unwrap(), b"not json");
        // Nothing saves over it until it is fixed.
        assert!(broken.list.add(w).is_err());
        assert!(broken.all().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), b"not json");
    }

    #[::core::prelude::v1::test]
    fn failed_removals_keep_the_wakeup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = WakeupStore::load(path.clone());
        let w = wakeup("a", "2026-10-09T14:02:00Z", "2026-10-10T09:00:00Z", "Note");
        store.list.add(w.clone()).unwrap();
        // Saving fails once the file's place is a folder.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(store.list.remove("a").is_err());
        assert!(store.list.remove_where(|_| true).is_err());
        assert_eq!(store.all(), std::slice::from_ref(&w));
        std::fs::remove_dir(&path).unwrap();
        assert_eq!(store.list.remove("a").unwrap(), Some(w));
        assert!(WakeupStore::load(path).all().is_empty());
    }
}
