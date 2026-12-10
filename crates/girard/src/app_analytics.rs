//! Token use, cost and time over every project, archived ones included, for
//! Settings › Analytics. No UI here.

use chrono::{DateTime, Datelike as _, Local, NaiveDate, Utc};
use providers::api_cost::{Prices, Tally};

use crate::{
    kanban::Stage,
    project_analytics::{AnalyticsInput, usd},
    token_usage::{TimeTotal, UsageTotal},
};

/// How far back Settings › Analytics looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Range {
    Week,
    #[default]
    Month,
    Quarter,
    All,
}

impl Range {
    pub const ALL: [Range; 4] = [Self::Week, Self::Month, Self::Quarter, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::Week => "7d",
            Self::Month => "30d",
            Self::Quarter => "90d",
            Self::All => "All",
        }
    }

    /// The days it covers, today included; `None` for all of them.
    pub fn days(self) -> Option<u64> {
        match self {
            Self::Week => Some(7),
            Self::Month => Some(30),
            Self::Quarter => Some(90),
            Self::All => None,
        }
    }

    /// Its first day, for `today`; `None` for all time.
    pub fn since(self, today: NaiveDate) -> Option<NaiveDate> {
        self.days().map(|n| today - chrono::Days::new(n - 1))
    }

    /// In the status line: "last 30 days".
    pub fn phrase(self) -> &'static str {
        match self {
            Self::Week => "last 7 days",
            Self::Month => "last 30 days",
            Self::Quarter => "last 90 days",
            Self::All => "all time",
        }
    }
}

/// A project as the analytics name it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectKey {
    /// `None` for chats outside any project.
    pub id: Option<String>,
    pub name: String,
    /// Only the archive still has it.
    pub removed: bool,
}

/// One bar of the chart: a day, or a week for all time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bucket {
    pub tokens: Tally,
    pub time: TimeTotal,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectUsage {
    pub key: ProjectKey,
    pub total: UsageTotal,
    /// One per chart bar, oldest first.
    pub buckets: Vec<Bucket>,
    pub done: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TopTicket {
    pub title: String,
    /// Index into [`AppAnalytics::projects`].
    pub project: usize,
    pub usage: UsageTotal,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppAnalytics {
    pub range: Range,
    /// Each bar's first day, oldest first.
    pub starts: Vec<NaiveDate>,
    /// 1, or 7 when each bar is a week.
    pub bucket_days: u32,
    /// Projects that used anything, most expensive first.
    pub projects: Vec<ProjectUsage>,
    pub total: UsageTotal,
    pub done: u32,
    /// Tickets that used anything, most expensive first.
    pub tickets: Vec<TopTicket>,
}

impl AppAnalytics {
    pub fn is_empty(&self) -> bool {
        self.total.is_empty() && self.done == 0
    }
}

/// How many bars the all-time chart may have before its weeks start later.
const MAX_WEEKS: i64 = 104;

pub fn compute(
    projects: Vec<(ProjectKey, AnalyticsInput)>,
    range: Range,
    today: NaiveDate,
    prices: Option<&Prices>,
) -> AppAnalytics {
    let since = range.since(today);
    let in_range = |at: DateTime<Utc>| {
        since.is_none_or(|since| at.with_timezone(&Local).date_naive() >= since)
    };
    let earliest = projects
        .iter()
        .flat_map(|(_, input)| &input.sessions)
        .flat_map(|s| &s.turns)
        .map(|t| t.day)
        .min();
    let (starts, bucket_days) = bucket_starts(range, today, earliest);
    let first = starts[0];
    let count = starts.len();

    let mut out = Vec::new();
    let mut tickets = Vec::new();
    for (key, input) in projects {
        let project_ix = out.len();
        let mut total = UsageTotal::default();
        let mut done = 0;
        for ticket in input.tickets.iter().filter(|t| in_range(t.active_at)) {
            let mut usage = UsageTotal::default();
            for entry in ticket.usage.values() {
                usage.add(&entry.usage);
            }
            total.add(&usage);
            if ticket.stage == Stage::Done {
                done += 1;
            }
            if !usage.is_empty() {
                tickets.push(TopTicket {
                    title: ticket.title.clone(),
                    project: project_ix,
                    usage,
                });
            }
        }
        let mut buckets = vec![Bucket::default(); count];
        for session in &input.sessions {
            if let (Some(_), Some(usage)) = (session.source, &session.usage)
                && in_range(session.active_at)
            {
                total.add(usage);
            }
            for turn in &session.turns {
                let Ok(ix) = usize::try_from((turn.day - first).num_days() / bucket_days as i64)
                else {
                    continue;
                };
                let Some(bucket) = buckets.get_mut(ix) else {
                    continue;
                };
                bucket.time.add(&turn.time);
                if let Some((model, tokens)) = &turn.tokens {
                    bucket.tokens.add(model, *tokens);
                }
            }
        }
        if total.is_empty() && done == 0 && buckets.iter().all(|b| b.tokens.0.is_empty()) {
            continue;
        }
        out.push(ProjectUsage {
            key,
            total,
            buckets,
            done,
        });
    }

    // Most expensive first; by tokens when prices aren't known.
    let rank = |usage: &UsageTotal| {
        (
            usd(&usage.models, prices).unwrap_or(0.),
            usage.models.tokens().total(),
        )
    };
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by(|a, b| {
        let (ua, ta) = rank(&out[*a].total);
        let (ub, tb) = rank(&out[*b].total);
        ub.total_cmp(&ua).then(tb.cmp(&ta))
    });
    let mut new_ix = vec![0; out.len()];
    for (new, old) in order.iter().enumerate() {
        new_ix[*old] = new;
    }
    let mut slots: Vec<Option<ProjectUsage>> = out.into_iter().map(Some).collect();
    let projects: Vec<ProjectUsage> = order.iter().map(|ix| slots[*ix].take().unwrap()).collect();
    for ticket in &mut tickets {
        ticket.project = new_ix[ticket.project];
    }
    tickets.sort_by(|a, b| {
        let (ua, ta) = rank(&a.usage);
        let (ub, tb) = rank(&b.usage);
        ub.total_cmp(&ua).then(tb.cmp(&ta))
    });

    let mut total = UsageTotal::default();
    for p in &projects {
        total.add(&p.total);
    }
    AppAnalytics {
        range,
        starts,
        bucket_days,
        done: projects.iter().map(|p| p.done).sum(),
        projects,
        total,
        tickets,
    }
}

/// The chart's bars for `range`: each one's first day, oldest first, and
/// how many days each covers (1, or 7 for all time, from the Monday of the
/// `earliest` day's week). Never empty.
pub fn bucket_starts(
    range: Range,
    today: NaiveDate,
    earliest: Option<NaiveDate>,
) -> (Vec<NaiveDate>, u32) {
    let (first, bucket_days) = match range.since(today) {
        Some(since) => (since, 1),
        None => {
            let earliest = earliest
                .unwrap_or(today)
                .min(today)
                .max(today - chrono::Days::new(MAX_WEEKS as u64 * 7));
            // Weeks start on Monday.
            let monday =
                earliest - chrono::Days::new(earliest.weekday().num_days_from_monday() as u64);
            (monday, 7)
        }
    };
    let count = ((today - first).num_days() / bucket_days as i64 + 1).max(1) as usize;
    let starts = (0..count)
        .map(|ix| first + chrono::Days::new((ix * bucket_days as usize) as u64))
        .collect();
    (starts, bucket_days)
}

/// Adds `archived` to the live projects' inputs, and gives projects only
/// the archive still has, and chats outside projects, inputs of their own.
pub fn with_archive(
    mut projects: Vec<(ProjectKey, AnalyticsInput)>,
    archived: &[crate::archive::ArchiveEntry],
    live: &std::collections::HashSet<String>,
    now: DateTime<Utc>,
    today: NaiveDate,
) -> Vec<(ProjectKey, AnalyticsInput)> {
    for entry in archived.iter().filter(|e| !live.contains(&e.id)) {
        let ix = projects
            .iter()
            .position(|(key, _)| key.id == entry.project_id)
            .unwrap_or_else(|| {
                let key = ProjectKey {
                    id: entry.project_id.clone(),
                    name: if entry.project_id.is_some() {
                        entry.project_name.clone()
                    } else {
                        "No project".into()
                    },
                    removed: entry.project_id.is_some(),
                };
                let input = AnalyticsInput {
                    tickets: Vec::new(),
                    sessions: Vec::new(),
                    now,
                    today,
                    live: live.clone(),
                };
                projects.push((key, input));
                projects.len() - 1
            });
        projects[ix].1.add_archived([entry]);
    }
    projects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project_analytics::{DayTurn, SessionInput, Source, TicketInput};
    use crate::token_usage::{TicketSessionUsage, UsageRole};
    use chrono::TimeZone as _;
    use providers::api_cost::TokenCount;
    use std::collections::BTreeMap;

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 10, day).unwrap()
    }

    fn at(day: u32) -> DateTime<Utc> {
        Local
            .with_ymd_and_hms(2026, 10, day, 12, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn usage(tokens: u64) -> UsageTotal {
        let mut u = UsageTotal {
            turns: 1,
            ..Default::default()
        };
        u.models.add(
            "m",
            TokenCount {
                input: tokens,
                ..Default::default()
            },
        );
        u
    }

    fn ticket(title: &str, tokens: u64, day: u32) -> TicketInput {
        let mut map = BTreeMap::new();
        map.insert(
            "s".to_string(),
            TicketSessionUsage {
                role: UsageRole::Implementation,
                usage: usage(tokens),
            },
        );
        TicketInput {
            title: title.into(),
            stage: Stage::Done,
            usage: map,
            stages: Vec::new(),
            active_at: at(day),
            ended_at: None,
        }
    }

    fn turn(day: NaiveDate, tokens: u64) -> DayTurn {
        DayTurn {
            day,
            tokens: Some((
                "m".into(),
                TokenCount {
                    input: tokens,
                    ..Default::default()
                },
            )),
            time: TimeTotal::default(),
            turns: 1,
        }
    }

    fn project(
        name: &str,
        tickets: Vec<TicketInput>,
        sessions: Vec<SessionInput>,
    ) -> (ProjectKey, AnalyticsInput) {
        (
            ProjectKey {
                id: Some(name.into()),
                name: name.into(),
                removed: false,
            },
            AnalyticsInput {
                tickets,
                sessions,
                now: at(31),
                today: date(31),
                live: Default::default(),
            },
        )
    }

    #[test]
    fn projects_rank_by_use_within_the_range() {
        let small = project("small", vec![ticket("A", 10, 30)], Vec::new());
        let big = project(
            "big",
            vec![ticket("B", 100, 29), ticket("Old", 1000, 1)],
            vec![SessionInput {
                source: Some(Source::Chats),
                usage: Some(usage(5)),
                turns: vec![turn(date(31), 7), turn(date(1), 9)],
                active_at: at(31),
            }],
        );
        let empty = project("empty", Vec::new(), Vec::new());
        let a = compute(vec![small, big, empty], Range::Week, date(31), None);
        assert_eq!(a.starts.len(), 7);
        let names: Vec<&str> = a.projects.iter().map(|p| p.key.name.as_str()).collect();
        assert_eq!(names, ["big", "small"]);
        // "Old" finished before the week.
        assert_eq!(a.projects[0].total.models.tokens().total(), 105);
        assert_eq!(a.done, 2);
        assert_eq!(a.tickets.len(), 2);
        assert_eq!(a.tickets[0].title, "B");
        assert_eq!(a.projects[a.tickets[1].project].key.name, "small");
        // Only today's turn falls in the week's chart.
        assert_eq!(a.projects[0].buckets[6].tokens.tokens().total(), 7);
    }

    #[test]
    fn the_archive_adds_deleted_items_once_and_keeps_removed_projects() {
        use crate::archive::{ArchiveEntry, Kind, Role};
        let entry = |id: &str, project: Option<&str>| ArchiveEntry {
            id: id.into(),
            kind: Kind::Chat,
            project_id: project.map(str::to_string),
            project_name: "gone".into(),
            title: id.into(),
            created_at: at(30),
            finished_at: at(30),
            usage: BTreeMap::from([(Role::Chat, usage(40))]),
            days: Vec::new(),
            stage: None,
            stages: Vec::new(),
        };
        let live: std::collections::HashSet<String> = ["still-here".to_string()].into();
        let projects = with_archive(
            vec![project("p", Vec::new(), Vec::new())],
            &[
                entry("deleted", Some("p")),
                entry("still-here", Some("p")),
                entry("old", Some("removed-id")),
                entry("loose", None),
            ],
            &live,
            at(31),
            date(31),
        );
        assert_eq!(projects.len(), 3);
        assert_eq!(projects[0].1.sessions.len(), 1);
        assert_eq!(
            projects[1].0,
            ProjectKey {
                id: Some("removed-id".into()),
                name: "gone".into(),
                removed: true
            }
        );
        assert_eq!(projects[2].0.name, "No project");
        let a = compute(projects, Range::Month, date(31), None);
        assert_eq!(a.total.models.tokens().total(), 120);
    }

    #[test]
    fn all_time_bars_are_weeks_from_the_first_turn() {
        let p = project(
            "p",
            vec![ticket("Old", 1000, 1)],
            vec![SessionInput {
                source: None,
                usage: None,
                turns: vec![turn(date(1), 9), turn(date(31), 1)],
                active_at: at(31),
            }],
        );
        let a = compute(vec![p], Range::All, date(31), None);
        assert_eq!(a.bucket_days, 7);
        // 1 Oct 2026 is a Thursday; its week starts on Monday 28 Sep.
        assert_eq!(a.starts[0], NaiveDate::from_ymd_opt(2026, 9, 28).unwrap());
        assert_eq!(a.starts.len(), 5);
        assert_eq!(a.projects[0].buckets[0].tokens.tokens().total(), 9);
        assert_eq!(a.projects[0].buckets[4].tokens.tokens().total(), 1);
        assert_eq!(a.total.models.tokens().total(), 1000);
    }
}
