//! The usage archive: a SQLite database that keeps what finished tickets,
//! chats and automation runs used, so their analytics outlive them. A ticket
//! is archived when it reaches Done and again before it is deleted; a chat
//! or run before it is deleted. No UI here.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, NaiveDate, Utc};
use providers::api_cost::{Tally, TokenCount};
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::{
    kanban::{Stage, StageEntry, Ticket},
    project_analytics::{self, DayTurn, SessionInput, Source, TicketInput},
    store::{self, SessionRecord},
    token_usage::{TicketSessionUsage, TimeTotal, UsageRole, UsageTotal},
};

/// The schema version this build writes, kept in `PRAGMA user_version`.
const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE archive_items (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('ticket', 'chat', 'automation')),
    project_id TEXT,
    project_name TEXT NOT NULL,
    title TEXT NOT NULL,
    created_at TEXT NOT NULL,
    finished_at TEXT NOT NULL,
    archived_at TEXT NOT NULL,
    stage TEXT,
    stages TEXT NOT NULL DEFAULT '[]'
);
CREATE INDEX archive_items_project ON archive_items (project_id);
CREATE TABLE archive_usage (
    item_id TEXT NOT NULL REFERENCES archive_items (id) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK (role IN ('implementation', 'review', 'chat')),
    turns INTEGER NOT NULL,
    unreported_turns INTEGER NOT NULL,
    from_turn_records INTEGER NOT NULL,
    llm_ms INTEGER NOT NULL,
    tool_ms INTEGER NOT NULL,
    waiting_ms INTEGER NOT NULL,
    unsplit_ms INTEGER NOT NULL,
    PRIMARY KEY (item_id, role)
);
CREATE TABLE archive_models (
    item_id TEXT NOT NULL REFERENCES archive_items (id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    model TEXT NOT NULL,
    input INTEGER NOT NULL,
    output INTEGER NOT NULL,
    cache_read INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    PRIMARY KEY (item_id, role, model)
);
CREATE TABLE archive_days (
    item_id TEXT NOT NULL REFERENCES archive_items (id) ON DELETE CASCADE,
    day TEXT NOT NULL,
    model TEXT NOT NULL,
    input INTEGER NOT NULL,
    output INTEGER NOT NULL,
    cache_read INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    cache_write_1h INTEGER NOT NULL,
    turns INTEGER NOT NULL,
    llm_ms INTEGER NOT NULL,
    tool_ms INTEGER NOT NULL,
    waiting_ms INTEGER NOT NULL,
    unsplit_ms INTEGER NOT NULL,
    PRIMARY KEY (item_id, day, model)
);
";

/// What an archived item was.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Ticket,
    Chat,
    Automation,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ticket => "ticket",
            Self::Chat => "chat",
            Self::Automation => "automation",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "ticket" => Self::Ticket,
            "chat" => Self::Chat,
            "automation" => Self::Automation,
            other => bail!("Unknown archive kind {other:?}"),
        })
    }
}

/// Whose work a usage total is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Implementation,
    Review,
    Chat,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::Implementation => "implementation",
            Self::Review => "review",
            Self::Chat => "chat",
        }
    }

    fn parse(s: &str) -> Result<Self> {
        Ok(match s {
            "implementation" => Self::Implementation,
            "review" => Self::Review,
            "chat" => Self::Chat,
            other => bail!("Unknown archive role {other:?}"),
        })
    }
}

/// One day's turns of a model; `model` is `None` for turns that reported no
/// tokens.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Day {
    pub day: NaiveDate,
    pub model: Option<String>,
    pub tokens: TokenCount,
    pub turns: u32,
    pub time: TimeTotal,
}

impl Day {
    /// Adds `other`'s turns, of the same day and model.
    fn add(&mut self, other: &Day) {
        self.turns += other.turns;
        self.time.add(&other.time);
        self.tokens.add(other.tokens);
    }

    /// It as turns for the analytics' daily chart.
    pub fn turn(&self) -> DayTurn {
        DayTurn {
            day: self.day,
            tokens: self.model.clone().map(|m| (m, self.tokens)),
            time: self.time.clone(),
            turns: self.turns,
        }
    }
}

/// A finished ticket, chat or automation run as the archive keeps it.
#[derive(Clone, Debug, PartialEq)]
pub struct ArchiveEntry {
    /// The ticket's id, or the session's for a chat or automation run.
    pub id: String,
    pub kind: Kind,
    pub project_id: Option<String>,
    /// The project's name when archived, for a project removed since.
    pub project_name: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    /// When the ticket reached Done, or the chat was last active.
    pub finished_at: DateTime<Utc>,
    pub usage: BTreeMap<Role, UsageTotal>,
    pub days: Vec<Day>,
    /// Tickets only: the stage it was in, Done unless it was deleted
    /// before then.
    pub stage: Option<Stage>,
    /// Tickets only: when it entered each stage.
    pub stages: Vec<StageEntry>,
}

impl ArchiveEntry {
    /// `ticket` with its usage by role and the turns of `sessions` (its own
    /// and its reviewer's) by day. Once the reviewer's conversation is gone,
    /// its turns come from the days the ticket kept of them.
    pub fn ticket(ticket: &Ticket, project_name: &str, sessions: &[&SessionRecord]) -> Self {
        let mut usage: BTreeMap<Role, UsageTotal> = BTreeMap::new();
        for entry in ticket.usage.values() {
            let role = match entry.role {
                UsageRole::Implementation => Role::Implementation,
                UsageRole::Review => Role::Review,
            };
            usage.entry(role).or_default().add(&entry.usage);
        }
        let own = sessions.iter().find(|s| s.id == ticket.session_id);
        let reviewer_here = ticket
            .review
            .as_ref()
            .is_some_and(|r| sessions.iter().any(|s| s.id == r.session_id));
        let created_at = ticket
            .stages
            .first()
            .map(|e| e.at)
            .or(own.map(|s| s.created_at))
            .unwrap_or_else(Utc::now);
        // A ticket is archived when it is Done, or as it is deleted.
        let finished_at = ticket
            .stages
            .iter()
            .rev()
            .find(|e| e.stage == Stage::Done)
            .filter(|_| ticket.stage == Stage::Done)
            .map_or_else(Utc::now, |e| e.at);
        Self {
            id: ticket.id.clone(),
            kind: Kind::Ticket,
            project_id: Some(ticket.project_id.clone()),
            project_name: project_name.to_string(),
            title: ticket.title.clone(),
            created_at,
            finished_at,
            usage,
            days: days_of(sessions, kept_review_days(ticket, reviewer_here)),
            stage: Some(ticket.stage),
            stages: ticket.stages.clone(),
        }
    }

    /// A chat or automation run, by `record.automation_id`.
    pub fn session(record: &SessionRecord, project_name: &str) -> Self {
        let mut usage = BTreeMap::new();
        if let Some(total) = &record.usage {
            usage.insert(Role::Chat, total.clone());
        }
        Self {
            id: record.id.clone(),
            kind: if record.automation_id.is_some() {
                Kind::Automation
            } else {
                Kind::Chat
            },
            project_id: record.project_id.clone(),
            project_name: project_name.to_string(),
            title: record.title.clone(),
            created_at: record.created_at,
            finished_at: record.updated_at,
            usage,
            days: session_days(record),
            stage: None,
            stages: Vec::new(),
        }
    }

    /// Everything it used.
    pub fn total(&self) -> UsageTotal {
        let mut total = UsageTotal::default();
        for usage in self.usage.values() {
            total.add(usage);
        }
        total
    }

    /// Its days as turns for the analytics' daily chart.
    pub fn day_turns(&self) -> Vec<DayTurn> {
        self.days.iter().map(Day::turn).collect()
    }

    /// What the project analytics read of it: a ticket, and its turns as a
    /// session the ticket counts.
    pub fn analytics_input(&self) -> (Option<TicketInput>, SessionInput) {
        let turns = self.day_turns();
        match self.kind {
            Kind::Ticket => {
                let usage = self
                    .usage
                    .iter()
                    .filter_map(|(role, usage)| {
                        let role = match role {
                            Role::Implementation => UsageRole::Implementation,
                            Role::Review => UsageRole::Review,
                            Role::Chat => return None,
                        };
                        let entry = TicketSessionUsage {
                            role,
                            usage: usage.clone(),
                        };
                        Some((format!("archived:{}", role.label()), entry))
                    })
                    .collect();
                let ticket = TicketInput {
                    title: self.title.clone(),
                    stage: self.stage.unwrap_or(Stage::Done),
                    usage,
                    stages: self.stages.clone(),
                    active_at: self.finished_at,
                    ended_at: Some(self.finished_at),
                };
                let session = SessionInput {
                    source: None,
                    usage: None,
                    turns,
                    active_at: self.finished_at,
                };
                (Some(ticket), session)
            }
            Kind::Chat | Kind::Automation => {
                let source = if self.kind == Kind::Chat {
                    Source::Chats
                } else {
                    Source::Automations
                };
                let session = SessionInput {
                    source: Some(source),
                    usage: Some(self.total()),
                    turns,
                    active_at: self.finished_at,
                };
                (None, session)
            }
        }
    }
}

/// `record`'s turn footers, summed by day and model.
pub fn session_days(record: &SessionRecord) -> Vec<Day> {
    days_of(&[record], &[])
}

/// The days `ticket` keeps of its reviewer's turns, once the reviewer's
/// conversation is gone; none while it is still `here` to count.
pub fn kept_review_days(ticket: &Ticket, here: bool) -> &[Day] {
    match &ticket.review {
        Some(review) if !here => &review.days,
        _ => &[],
    }
}

/// `sessions`' turn footers and the `kept` days, summed by day and model.
fn days_of(sessions: &[&SessionRecord], kept: &[Day]) -> Vec<Day> {
    let mut days: BTreeMap<(NaiveDate, Option<String>), Day> = BTreeMap::new();
    for day in kept {
        days.entry((day.day, day.model.clone()))
            .or_insert_with(|| Day {
                day: day.day,
                model: day.model.clone(),
                ..Default::default()
            })
            .add(day);
    }
    for session in sessions {
        for turn in project_analytics::turns_of(session, NaiveDate::MIN) {
            let model = turn.tokens.as_ref().map(|(m, _)| m.clone());
            let day = days
                .entry((turn.day, model.clone()))
                .or_insert_with(|| Day {
                    day: turn.day,
                    model,
                    ..Default::default()
                });
            day.turns += turn.turns;
            day.time.add(&turn.time);
            if let Some((_, tokens)) = &turn.tokens {
                day.tokens.add(*tokens);
            }
        }
    }
    days.into_values().collect()
}

pub fn path() -> PathBuf {
    store::data_dir().join("girard.db")
}

pub(crate) fn open() -> Result<Connection> {
    open_at(&path())
}

pub(crate) fn open_at(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("Cannot create {}", dir.display()))?;
    }
    let mut conn =
        Connection::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", true)?;
    migrate(&mut conn)?;
    // Additive tables, which older builds ignore, so the version stays.
    conn.execute_batch(crate::speed::SCHEMA)?;
    Ok(conn)
}

fn migrate(conn: &mut Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version > VERSION {
        bail!("The usage archive is from a newer Girard (schema {version})");
    }
    if version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        tx.pragma_update(None, "user_version", VERSION)?;
        tx.commit()?;
    }
    Ok(())
}

/// Saves `entries`, replacing what the archive had of them.
pub fn upsert(entries: &[ArchiveEntry]) -> Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    // A chat that never used anything isn't worth keeping.
    let kept: Vec<&ArchiveEntry> = entries
        .iter()
        .filter(|e| e.kind == Kind::Ticket || !e.usage.is_empty() || !e.days.is_empty())
        .collect();
    if kept.is_empty() {
        return Ok(());
    }
    let mut conn = open()?;
    let tx = conn.transaction()?;
    for entry in kept {
        write_entry(&tx, entry)?;
    }
    tx.commit()?;
    Ok(())
}

fn write_entry(tx: &Transaction, e: &ArchiveEntry) -> Result<()> {
    tx.execute("DELETE FROM archive_items WHERE id = ?1", [&e.id])?;
    tx.execute(
        "INSERT INTO archive_items (id, kind, project_id, project_name, title, created_at,
            finished_at, archived_at, stage, stages)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            e.id,
            e.kind.as_str(),
            e.project_id,
            e.project_name,
            e.title,
            e.created_at.to_rfc3339(),
            e.finished_at.to_rfc3339(),
            Utc::now().to_rfc3339(),
            e.stage.map(|s| serde_json::to_string(&s)).transpose()?,
            serde_json::to_string(&e.stages)?,
        ],
    )?;
    for (role, usage) in &e.usage {
        let t = &usage.time;
        tx.execute(
            "INSERT INTO archive_usage (item_id, role, turns, unreported_turns,
                from_turn_records, llm_ms, tool_ms, waiting_ms, unsplit_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                e.id,
                role.as_str(),
                usage.turns,
                usage.unreported_turns,
                usage.from_turn_records,
                t.llm_ms as i64,
                t.tool_ms as i64,
                t.waiting_ms as i64,
                t.unsplit_ms as i64,
            ],
        )?;
        for (model, c) in &usage.models.0 {
            tx.execute(
                "INSERT INTO archive_models (item_id, role, model, input, output, cache_read,
                    cache_write, cache_write_1h)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    e.id,
                    role.as_str(),
                    model,
                    c.input as i64,
                    c.output as i64,
                    c.cache_read as i64,
                    c.cache_write as i64,
                    c.cache_write_1h as i64,
                ],
            )?;
        }
    }
    for d in &e.days {
        let (c, t) = (&d.tokens, &d.time);
        tx.execute(
            "INSERT INTO archive_days (item_id, day, model, input, output, cache_read,
                cache_write, cache_write_1h, turns, llm_ms, tool_ms, waiting_ms, unsplit_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                e.id,
                d.day.to_string(),
                d.model.as_deref().unwrap_or(""),
                c.input as i64,
                c.output as i64,
                c.cache_read as i64,
                c.cache_write as i64,
                c.cache_write_1h as i64,
                d.turns,
                t.llm_ms as i64,
                t.tool_ms as i64,
                t.waiting_ms as i64,
                t.unsplit_ms as i64,
            ],
        )?;
    }
    Ok(())
}

/// Everything archived; nothing before the archive's first write.
pub fn load() -> Result<Vec<ArchiveEntry>> {
    if !path().exists() {
        return Ok(Vec::new());
    }
    let conn = open()?;
    let mut entries: BTreeMap<String, ArchiveEntry> = BTreeMap::new();
    let mut items = conn.prepare(
        "SELECT id, kind, project_id, project_name, title, created_at, finished_at, stage,
            stages
         FROM archive_items",
    )?;
    let rows = items.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, String>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, String>(8)?,
        ))
    })?;
    for row in rows {
        let (id, kind, project_id, project_name, title, created, finished, stage, stages) = row?;
        entries.insert(
            id.clone(),
            ArchiveEntry {
                id,
                kind: Kind::parse(&kind)?,
                project_id,
                project_name,
                title,
                created_at: time(&created)?,
                finished_at: time(&finished)?,
                usage: BTreeMap::new(),
                days: Vec::new(),
                stage: stage.and_then(|s| serde_json::from_str(&s).ok()),
                stages: serde_json::from_str(&stages).unwrap_or_default(),
            },
        );
    }

    let mut usage = conn.prepare(
        "SELECT item_id, role, turns, unreported_turns, from_turn_records, llm_ms, tool_ms,
            waiting_ms, unsplit_ms FROM archive_usage",
    )?;
    let rows = usage.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            UsageTotal {
                models: Tally::default(),
                turns: r.get(2)?,
                unreported_turns: r.get(3)?,
                from_turn_records: r.get(4)?,
                time: TimeTotal {
                    llm_ms: r.get::<_, i64>(5)? as u64,
                    tool_ms: r.get::<_, i64>(6)? as u64,
                    waiting_ms: r.get::<_, i64>(7)? as u64,
                    unsplit_ms: r.get::<_, i64>(8)? as u64,
                },
            },
        ))
    })?;
    for row in rows {
        let (id, role, total) = row?;
        if let Some(entry) = entries.get_mut(&id) {
            entry.usage.insert(Role::parse(&role)?, total);
        }
    }

    let mut models = conn.prepare(
        "SELECT item_id, role, model, input, output, cache_read, cache_write, cache_write_1h
         FROM archive_models",
    )?;
    let rows = models.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            tokens(r, 3)?,
        ))
    })?;
    for row in rows {
        let (id, role, model, count) = row?;
        if let Some(entry) = entries.get_mut(&id) {
            entry
                .usage
                .entry(Role::parse(&role)?)
                .or_default()
                .models
                .add(&model, count);
        }
    }

    let mut days = conn.prepare(
        "SELECT item_id, day, model, input, output, cache_read, cache_write, cache_write_1h,
            turns, llm_ms, tool_ms, waiting_ms, unsplit_ms
         FROM archive_days ORDER BY day",
    )?;
    let rows = days.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            tokens(r, 3)?,
            r.get::<_, u32>(8)?,
            TimeTotal {
                llm_ms: r.get::<_, i64>(9)? as u64,
                tool_ms: r.get::<_, i64>(10)? as u64,
                waiting_ms: r.get::<_, i64>(11)? as u64,
                unsplit_ms: r.get::<_, i64>(12)? as u64,
            },
        ))
    })?;
    for row in rows {
        let (id, day, model, tokens, turns, time) = row?;
        if let Some(entry) = entries.get_mut(&id) {
            entry.days.push(Day {
                day: day
                    .parse()
                    .with_context(|| format!("Bad archive day {day:?}"))?,
                model: (!model.is_empty()).then_some(model),
                tokens,
                turns,
                time,
            });
        }
    }
    Ok(entries.into_values().collect())
}

fn tokens(r: &rusqlite::Row, from: usize) -> rusqlite::Result<TokenCount> {
    Ok(TokenCount {
        input: r.get::<_, i64>(from)? as u64,
        output: r.get::<_, i64>(from + 1)? as u64,
        cache_read: r.get::<_, i64>(from + 2)? as u64,
        cache_write: r.get::<_, i64>(from + 3)? as u64,
        cache_write_1h: r.get::<_, i64>(from + 4)? as u64,
    })
}

fn time(s: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)
        .with_context(|| format!("Bad archive time {s:?}"))?
        .with_timezone(&Utc))
}

/// The ids the archive has.
pub fn archived_ids() -> Result<HashSet<String>> {
    if !path().exists() {
        return Ok(HashSet::new());
    }
    let conn = open()?;
    let mut stmt = conn.prepare("SELECT id FROM archive_items")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ids)
}

/// Whether the archive has `id`.
#[cfg(test)]
pub fn contains(id: &str) -> Result<bool> {
    if !path().exists() {
        return Ok(false);
    }
    use rusqlite::OptionalExtension as _;
    let conn = open()?;
    Ok(conn
        .query_row(
            "SELECT 1 FROM archive_items WHERE id = ?1",
            [id],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    fn count(input: u64, output: u64) -> TokenCount {
        TokenCount {
            input,
            output,
            ..Default::default()
        }
    }

    fn entry(id: &str, kind: Kind) -> ArchiveEntry {
        let mut impl_usage = UsageTotal {
            turns: 3,
            unreported_turns: 1,
            time: TimeTotal {
                llm_ms: 1_000,
                tool_ms: 2_000,
                waiting_ms: 3_000,
                unsplit_ms: 4,
            },
            ..Default::default()
        };
        impl_usage.models.add("claude-opus-5-5", count(10, 20));
        impl_usage.models.add("gpt-5.5", count(1, 2));
        let mut review = UsageTotal {
            turns: 1,
            from_turn_records: true,
            ..Default::default()
        };
        review.models.add("claude-opus-5-5", count(5, 5));
        let mut usage = BTreeMap::new();
        usage.insert(Role::Implementation, impl_usage);
        usage.insert(Role::Review, review);
        let at = Utc.with_ymd_and_hms(2026, 10, 20, 12, 0, 0).unwrap();
        ArchiveEntry {
            id: id.into(),
            kind,
            project_id: Some("p1".into()),
            project_name: "girard".into(),
            title: "Copilot Harness".into(),
            created_at: at,
            finished_at: at + chrono::Duration::hours(5),
            usage,
            days: vec![
                Day {
                    day: NaiveDate::from_ymd_opt(2026, 10, 20).unwrap(),
                    model: Some("claude-opus-5-5".into()),
                    tokens: count(10, 20),
                    turns: 2,
                    time: TimeTotal {
                        llm_ms: 900,
                        ..Default::default()
                    },
                },
                Day {
                    day: NaiveDate::from_ymd_opt(2026, 10, 21).unwrap(),
                    model: None,
                    tokens: TokenCount::default(),
                    turns: 1,
                    time: TimeTotal::default(),
                },
            ],
            stage: Some(Stage::Done),
            stages: vec![
                StageEntry {
                    stage: Stage::Todo,
                    at,
                },
                StageEntry {
                    stage: Stage::Done,
                    at: at + chrono::Duration::hours(5),
                },
            ],
        }
    }

    #[test]
    fn entries_round_trip() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().to_path_buf());
        assert!(load().unwrap().is_empty());
        let a = entry("t1", Kind::Ticket);
        let mut b = entry("s1", Kind::Chat);
        b.project_id = None;
        b.stage = None;
        b.stages.clear();
        upsert(&[a.clone(), b.clone()]).unwrap();
        let mut loaded = load().unwrap();
        loaded.sort_by(|x, y| y.id.cmp(&x.id));
        assert_eq!(loaded, vec![a, b]);
        assert_eq!(
            archived_ids().unwrap(),
            HashSet::from(["t1".to_string(), "s1".to_string()])
        );
    }

    #[test]
    fn upserting_again_replaces_every_row() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().to_path_buf());
        upsert(&[entry("t1", Kind::Ticket)]).unwrap();
        let mut smaller = entry("t1", Kind::Ticket);
        smaller.usage.remove(&Role::Review);
        smaller.days.truncate(1);
        smaller.title = "Renamed".into();
        upsert(&[smaller.clone()]).unwrap();
        assert_eq!(load().unwrap(), vec![smaller]);
        assert!(contains("t1").unwrap());
        assert!(!contains("t2").unwrap());
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("girard.db");
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "user_version", VERSION + 1)
            .unwrap();
        drop(conn);
        assert!(open_at(&path).is_err());
    }

    #[test]
    fn an_archived_ticket_reads_as_a_done_ticket_and_its_days() {
        let e = entry("t1", Kind::Ticket);
        let (ticket, session) = e.analytics_input();
        let ticket = ticket.unwrap();
        assert_eq!(ticket.stage, Stage::Done);
        assert_eq!(ticket.usage.len(), 2);
        assert_eq!(session.source, None);
        assert_eq!(session.turns.iter().map(|t| t.turns).sum::<u32>(), 3);
        let (none, chat) = entry("s1", Kind::Automation).analytics_input();
        assert!(none.is_none());
        assert_eq!(chat.source, Some(Source::Automations));
        assert_eq!(chat.usage.unwrap().turns, 4);
    }

    /// A turn footer at `at`.
    fn footer(at: DateTime<Utc>) -> crate::store::ChatItem {
        crate::store::ChatItem::Result {
            is_error: false,
            duration_ms: 1000,
            num_turns: 1,
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 0,
            at: Some(at),
            model: Some("m".into()),
            harness: None,
            timing: None,
        }
    }

    #[test]
    fn a_deleted_reviewers_days_stay_with_its_ticket() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().to_path_buf());
        let project = store::ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut ticket = Ticket::new(&project, "T".into(), "".into(), Default::default());
        ticket.set_stage(Stage::Done);
        let at = Utc.with_ymd_and_hms(2026, 11, 2, 12, 0, 0).unwrap();
        let mut own = SessionRecord::new(&project, Default::default());
        own.id = ticket.session_id.clone();
        own.items = crate::transcript::Transcript::from(vec![footer(at)]);
        let mut reviewer = SessionRecord::new(&project, Default::default());
        reviewer.review_of = Some(ticket.id.clone());
        reviewer.items = crate::transcript::Transcript::from(vec![footer(at), footer(at)]);
        ticket.review = Some(crate::kanban::Review::running(reviewer.id.clone()));

        let alive = ArchiveEntry::ticket(&ticket, "P", &[&own, &reviewer]);
        assert_eq!(alive.days.len(), 1, "one day of one model");
        assert_eq!(alive.days[0].turns, 3);
        // Saved while the reviewer is still there, they aren't counted twice.
        ticket.review.as_mut().unwrap().days = session_days(&reviewer);
        assert_eq!(
            ArchiveEntry::ticket(&ticket, "P", &[&own, &reviewer]),
            alive
        );
        // Gone, its turns come from the ticket.
        let gone = ArchiveEntry::ticket(&ticket, "P", &[&own]);
        assert_eq!(gone.days, alive.days);

        // Archiving again keeps them, with no clash of rows.
        upsert(&[alive]).unwrap();
        upsert(std::slice::from_ref(&gone)).unwrap();
        assert_eq!(load().unwrap(), vec![gone]);
    }

    #[test]
    fn review_days_round_trip_in_the_ticket_file() {
        let mut review = crate::kanban::Review::running("r".into());
        let old = serde_json::to_value(&review).unwrap();
        assert!(old.get("days").is_none(), "no days, no field");
        assert_eq!(
            serde_json::from_value::<crate::kanban::Review>(old).unwrap(),
            review
        );
        review.days = vec![Day {
            day: NaiveDate::from_ymd_opt(2026, 11, 2).unwrap(),
            model: Some("m".into()),
            tokens: count(10, 5),
            turns: 2,
            time: TimeTotal::default(),
        }];
        let json = serde_json::to_string(&review).unwrap();
        assert_eq!(
            serde_json::from_str::<crate::kanban::Review>(&json).unwrap(),
            review
        );
    }
}
