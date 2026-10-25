//! Automations: instructions an agent runs on a cron schedule, each in a
//! conversation of its own, kept on this machine and run by the workspace
//! once they fall due.

use std::path::PathBuf;

use anyhow::Result;
use chrono::{DateTime, Duration, Local, TimeZone, Utc};
use croner::{
    Cron,
    parser::{CronParser, Seconds, Year},
};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store;

const FILE: &str = "automations.json";
/// How late a run may start before the message says so.
const LATE_AFTER_MINUTES: i64 = 5;

/// What an automation's agent is told about its situation.
pub const AUTOMATION_INSTRUCTIONS: &str = "You are running as a Girard automation: Girard sends you \
the automation's instructions on a schedule, and each run starts a fresh conversation. Nobody \
watches the run as it happens, so finish the work on your own and avoid asking questions unless \
you cannot go on without an answer. End with a short summary of what you did and found.";

/// Schedules offered to fill the schedule field, with what they mean.
pub const PRESETS: &[(&str, &str)] = &[
    ("Every hour", "0 * * * *"),
    ("Every day at 9:00", "0 9 * * *"),
    ("Weekdays at 9:00", "0 9 * * 1-5"),
    ("Every Monday at 9:00", "0 9 * * 1"),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Automation {
    pub id: String,
    pub name: String,
    /// A cron expression, read in the user's time zone.
    pub schedule: String,
    /// What the agent is asked to do on every run.
    pub instructions: String,
    /// The project whose folder and tools the agent uses; `None` runs it in
    /// a folder of its own (see [`folder`]).
    #[serde(default)]
    pub project_id: Option<String>,
    /// The conversation that collects the runs.
    pub session_id: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_run_at: Option<DateTime<Utc>>,
    /// When the automation runs next, while enabled. A time that passed
    /// while Girard wasn't running makes it run once when Girard starts.
    #[serde(default)]
    pub next_run_at: Option<DateTime<Utc>>,
}

fn enabled() -> bool {
    true
}

impl Automation {
    /// Recomputes when the automation runs next, counting from `now`.
    pub fn reschedule(&mut self, now: DateTime<Utc>) {
        self.next_run_at = if self.enabled {
            next_run(&self.schedule, now)
        } else {
            None
        };
    }
}

/// Where an automation without a project runs.
pub fn folder(id: &str) -> PathBuf {
    store::data_dir().join("automations").join(id)
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    automations: Vec<Automation>,
}

/// Every automation, saved after each change.
pub struct AutomationStore {
    path: PathBuf,
    automations: Vec<Automation>,
}

impl AutomationStore {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self::load(store::data_dir().join(FILE))
    }

    fn load(path: PathBuf) -> Self {
        let automations = store::read_json::<Saved>(&path)
            .map(|saved| saved.automations)
            .unwrap_or_default();
        Self { path, automations }
    }

    fn save(&self) -> Result<()> {
        let saved = Saved {
            automations: self.automations.clone(),
        };
        let result = store::write_json(&self.path, &saved);
        if let Err(err) = &result {
            tracing::warn!("saving automations: {err:#}");
        }
        result
    }

    /// Adds `automation` if it can be saved, so it is never only in memory.
    pub fn add(&mut self, automation: Automation, cx: &mut Context<Self>) -> Result<()> {
        self.automations.push(automation);
        if let Err(err) = self.save() {
            self.automations.pop();
            return Err(err);
        }
        cx.notify();
        Ok(())
    }

    /// Replaces the automation with `automation`'s id, if it can be saved.
    pub fn update(&mut self, automation: Automation, cx: &mut Context<Self>) -> Result<()> {
        let Some(ix) = self.automations.iter().position(|a| a.id == automation.id) else {
            anyhow::bail!("This automation no longer exists.");
        };
        let before = std::mem::replace(&mut self.automations[ix], automation);
        if let Err(err) = self.save() {
            self.automations[ix] = before;
            return Err(err);
        }
        cx.notify();
        Ok(())
    }

    pub fn remove(&mut self, id: &str, cx: &mut Context<Self>) -> Option<Automation> {
        let ix = self.automations.iter().position(|a| a.id == id)?;
        let removed = self.automations.remove(ix);
        cx.notify();
        self.save().ok();
        Some(removed)
    }

    pub fn all(&self) -> &[Automation] {
        &self.automations
    }

    pub fn get(&self, id: &str) -> Option<&Automation> {
        self.automations.iter().find(|a| a.id == id)
    }
}

/// The automations on disk, for restoring sessions before the store exists.
pub fn load() -> Vec<Automation> {
    AutomationStore::load(store::data_dir().join(FILE)).automations
}

/// Reads a cron expression: five fields (minute, hour, day of month, month,
/// day of week) or a nickname like `@daily`.
pub fn parse_schedule(expr: &str) -> Result<Cron, String> {
    let expr = expr.trim();
    if expr.is_empty() {
        return Err("Enter a schedule.".into());
    }
    CronParser::builder()
        .seconds(Seconds::Disallowed)
        .year(Year::Disallowed)
        .build()
        .parse(expr)
        .map_err(|e| format!("Not a valid schedule: {e}"))
}

/// The next `n` times `expr` falls due after `after`, read in `tz`.
pub fn next_runs<Tz: TimeZone>(
    expr: &str,
    after: DateTime<Utc>,
    tz: &Tz,
    n: usize,
) -> Result<Vec<DateTime<Utc>>, String> {
    let cron = parse_schedule(expr)?;
    let runs: Vec<DateTime<Utc>> = cron
        .iter_after(after.with_timezone(tz))
        .take(n)
        .map(|at| at.with_timezone(&Utc))
        .collect();
    if runs.is_empty() {
        return Err("This schedule never falls due.".into());
    }
    Ok(runs)
}

/// When `expr` falls due next after `after`, in the user's time zone.
pub fn next_run(expr: &str, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    next_runs(expr, after, &Local, 1).ok()?.into_iter().next()
}

/// The enabled automations due at `now`, soonest first. `retry_at` holds
/// back ones whose run failed recently.
pub fn due(
    automations: &[Automation],
    now: DateTime<Utc>,
    retry_at: impl Fn(&str) -> Option<DateTime<Utc>>,
) -> Vec<Automation> {
    let mut due: Vec<Automation> = automations
        .iter()
        .filter(|a| {
            a.enabled
                && a.next_run_at.is_some_and(|at| at <= now)
                && retry_at(&a.id).is_none_or(|at| at <= now)
        })
        .cloned()
        .collect();
    due.sort_by_key(|a| a.next_run_at);
    due
}

/// What the agent receives for a run: `scheduled_for` is the time the run
/// was due, or `None` when the user started it.
pub fn run_body(
    automation: &Automation,
    scheduled_for: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> String {
    run_body_in(automation, scheduled_for, now, &Local)
}

fn run_body_in<Tz: TimeZone>(
    automation: &Automation,
    scheduled_for: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    tz: &Tz,
) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let format = |at: DateTime<Utc>| {
        at.with_timezone(tz)
            .format("%a %-d %b %Y, %H:%M")
            .to_string()
    };
    let when = match scheduled_for {
        Some(at) if now - at > Duration::minutes(LATE_AFTER_MINUTES) => format!(
            "the run scheduled for {} (it is now {}; Girard wasn't running at the scheduled time)",
            format(at),
            format(now)
        ),
        Some(at) => format!("the run scheduled for {}", format(at)),
        None => format!("a run the user started by hand at {}", format(now)),
    };
    format!(
        "This is {when} of the automation \"{}\" (schedule `{}`). Nobody is watching this run \
live, so finish the work without asking questions where you can.\n\nInstructions:\n\n{}",
        automation.name,
        automation.schedule.trim(),
        automation.instructions.trim()
    )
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

    fn automation(id: &str, next: Option<&str>) -> Automation {
        Automation {
            id: id.into(),
            name: format!("Automation {id}"),
            schedule: "0 9 * * *".into(),
            instructions: "Triage new issues.".into(),
            project_id: None,
            session_id: format!("session-{id}"),
            enabled: true,
            created_at: utc("2026-10-01T00:00:00Z"),
            last_run_at: None,
            next_run_at: next.map(utc),
        }
    }

    #[::core::prelude::v1::test]
    fn parses_five_fields_and_nicknames_only() {
        assert!(parse_schedule("0 9 * * 1-5").is_ok());
        assert!(parse_schedule(" */15 * * * * ").is_ok());
        assert!(parse_schedule("@daily").is_ok());
        assert!(parse_schedule("@hourly").is_ok());
        assert!(parse_schedule("").is_err());
        assert!(parse_schedule("every morning").is_err());
        assert!(parse_schedule("61 * * * *").is_err());
        // Seconds would run the agent every second.
        assert!(parse_schedule("* * * * * *").is_err());
    }

    #[::core::prelude::v1::test]
    fn next_runs_are_read_in_the_time_zone() {
        let prague = FixedOffset::east_opt(2 * 3600).unwrap();
        let now = utc("2026-10-19T21:00:00Z");
        let runs = next_runs("0 9 * * *", now, &prague, 2).unwrap();
        assert_eq!(
            runs,
            [utc("2026-10-20T07:00:00Z"), utc("2026-10-21T07:00:00Z")]
        );
        // Weekdays skip the weekend: Fri 23 Oct, then Mon 26 Oct.
        let fri = utc("2026-10-22T08:00:00Z");
        let runs = next_runs("0 9 * * 1-5", fri, &prague, 2).unwrap();
        assert_eq!(
            runs,
            [utc("2026-10-23T07:00:00Z"), utc("2026-10-26T07:00:00Z")]
        );
        assert!(next_runs("nope", now, &prague, 1).is_err());
    }

    #[::core::prelude::v1::test]
    fn due_collapses_missed_runs_and_skips_paused_ones() {
        let mut paused = automation("paused", Some("2026-10-19T07:00:00Z"));
        paused.enabled = false;
        let all = [
            automation("later", Some("2026-10-19T08:00:00Z")),
            // Missed several days: still one run.
            automation("missed", Some("2026-10-15T07:00:00Z")),
            automation("future", Some("2026-10-20T07:00:00Z")),
            automation("unscheduled", None),
            automation("held", Some("2026-10-19T07:00:00Z")),
            paused,
        ];
        let now = utc("2026-10-19T09:00:00Z");
        let retry = |id: &str| (id == "held").then(|| utc("2026-10-19T09:01:00Z"));
        let ids: Vec<String> = due(&all, now, retry).into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["missed", "later"]);
        let ids: Vec<String> = due(&all, utc("2026-10-19T09:02:00Z"), retry)
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(ids, ["missed", "held", "later"]);
    }

    #[::core::prelude::v1::test]
    fn reschedule_counts_from_now_and_pauses() {
        let mut a = automation("a", None);
        a.reschedule(utc("2026-10-19T21:00:00Z"));
        assert!(
            a.next_run_at
                .is_some_and(|at| at > utc("2026-10-19T21:00:00Z"))
        );
        a.enabled = false;
        a.reschedule(utc("2026-10-19T21:00:00Z"));
        assert_eq!(a.next_run_at, None);
    }

    #[::core::prelude::v1::test]
    fn body_names_the_run_and_lateness() {
        let a = automation("a", None);
        let tz = Utc;
        let due = utc("2026-10-20T09:00:00Z");
        let on_time = run_body_in(&a, Some(due), utc("2026-10-20T09:00:20Z"), &tz);
        assert!(on_time.contains("the run scheduled for Tue 20 Oct 2026, 09:00 of"));
        assert!(on_time.contains("\"Automation a\" (schedule `0 9 * * *`)"));
        assert!(on_time.ends_with("Instructions:\n\nTriage new issues."));
        assert!(!on_time.contains("wasn't running"));
        let late = run_body_in(&a, Some(due), utc("2026-10-20T11:47:00Z"), &tz);
        assert!(late.contains("it is now Tue 20 Oct 2026, 11:47; Girard wasn't running"));
        let manual = run_body_in(&a, None, utc("2026-10-20T11:47:00Z"), &tz);
        assert!(manual.contains("started by hand at Tue 20 Oct 2026, 11:47"));
    }

    #[::core::prelude::v1::test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let mut store = AutomationStore::load(path.clone());
        assert!(store.all().is_empty());
        let a = automation("a", Some("2026-10-20T07:00:00Z"));
        store.automations.push(a.clone());
        store.save().unwrap();
        assert_eq!(AutomationStore::load(path.clone()).all(), [a]);
        std::fs::write(&path, b"not json").unwrap();
        assert!(AutomationStore::load(path).all().is_empty());
    }
}
