//! A project's token use, cost and time over its tickets, chats and
//! automation runs, for the project's Analytics dialog. No UI here.
//!
//! Totals come from the usage saved with tickets and sessions, so tickets
//! keep theirs after their sessions are deleted. The days come from turn
//! footers, which leave out subagents and deleted chats.

use std::collections::BTreeMap;

use chrono::{DateTime, Local, NaiveDate, Utc};
use providers::api_cost::{Prices, Tally, TokenCount};

use crate::{
    kanban::{Stage, StageEntry},
    store::{ChatItem, SessionRecord},
    token_usage::{self, TicketSessionUsage, TimeTotal, UsageRole, UsageTotal},
};

/// How many days the daily chart covers, today included.
pub const DAYS: usize = 30;

/// Where a project's usage came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Implementation,
    Review,
    Chats,
    Automations,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Self::Implementation => "Ticket work",
            Self::Review => "Code review",
            Self::Chats => "Chats",
            Self::Automations => "Automations",
        }
    }
}

/// What the analytics read of a ticket.
#[derive(Clone, Debug)]
pub struct TicketInput {
    pub title: String,
    pub stage: Stage,
    pub usage: BTreeMap<String, TicketSessionUsage>,
    pub stages: Vec<StageEntry>,
    /// When it reached Done, or was last worked on.
    pub active_at: DateTime<Utc>,
    /// When it stopped: an archived ticket deleted before Done spent no
    /// time in its last stage after that. `None` while it is on the board.
    pub ended_at: Option<DateTime<Utc>>,
}

/// What the analytics read of a session.
#[derive(Clone, Debug)]
pub struct SessionInput {
    /// `None` for a ticket's sessions, which its ticket counts; their turns
    /// still count toward the days.
    pub source: Option<Source>,
    pub usage: Option<UsageTotal>,
    pub turns: Vec<DayTurn>,
    /// When it was last active.
    pub active_at: DateTime<Utc>,
}

/// Turn footers on the local day they ended: one turn of a live session,
/// or an archived day's turns of one model.
#[derive(Clone, Debug)]
pub struct DayTurn {
    pub day: NaiveDate,
    /// The model and its tokens; `None` when the turns reported none.
    pub tokens: Option<(String, TokenCount)>,
    pub time: TimeTotal,
    pub turns: u32,
}

/// The turns of `record` that ended on `since` or later.
pub fn turns_of(record: &SessionRecord, since: NaiveDate) -> Vec<DayTurn> {
    record
        .items
        .results()
        .filter_map(|item| {
            let ChatItem::Result {
                at: Some(at),
                duration_ms,
                timing,
                ..
            } = item
            else {
                return None;
            };
            let day = at.with_timezone(&Local).date_naive();
            if day < since {
                return None;
            }
            let mut time = TimeTotal::default();
            time.turn(*duration_ms, timing.as_ref());
            let tokens = token_usage::footer_turn(item, record)
                .flatten()
                .map(|t| (t.model, t.tokens));
            Some(DayTurn {
                day,
                tokens,
                time,
                turns: 1,
            })
        })
        .collect()
}

/// Everything the analytics read of a project, taken on the UI thread.
#[derive(Clone, Debug)]
pub struct AnalyticsInput {
    pub tickets: Vec<TicketInput>,
    pub sessions: Vec<SessionInput>,
    pub now: DateTime<Utc>,
    /// The last day of the daily chart.
    pub today: NaiveDate,
    /// The ids of the tickets and sessions still here, which their archived
    /// copies mustn't count again.
    pub live: std::collections::HashSet<String>,
}

impl AnalyticsInput {
    /// Adds the archived tickets, chats and runs that aren't live any more,
    /// so deleted ones still count.
    pub fn add_archived<'a>(
        &mut self,
        archived: impl IntoIterator<Item = &'a crate::archive::ArchiveEntry>,
    ) {
        for entry in archived {
            if self.live.contains(&entry.id) {
                continue;
            }
            let (ticket, session) = entry.analytics_input();
            self.tickets.extend(ticket);
            self.sessions.push(session);
        }
    }
}

/// One day's turns.
#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub date: NaiveDate,
    pub tokens: Tally,
    pub time: TimeTotal,
    pub turns: u32,
}

/// The time tickets spent in a Kanban stage.
#[derive(Clone, Debug, PartialEq)]
pub struct StageTime {
    pub stage: Stage,
    pub total_ms: u64,
    /// The tickets that spent time in it.
    pub tickets: u32,
}

/// A ticket's usage over its sessions.
#[derive(Clone, Debug, PartialEq)]
pub struct TicketUsage {
    pub title: String,
    pub usage: UsageTotal,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectAnalytics {
    pub total: UsageTotal,
    /// The sources that used anything, in [`Source`] order.
    pub by_source: Vec<(Source, UsageTotal)>,
    /// Tickets that used anything, most tokens first.
    pub tickets: Vec<TicketUsage>,
    /// [`DAYS`] days, oldest first, ending today.
    pub days: Vec<Day>,
    /// To Do through Merging.
    pub stages: Vec<StageTime>,
    /// The average time from a ticket's creation to Done, of the tickets
    /// whose whole way there was logged.
    pub lead_time_ms: Option<u64>,
    pub ticket_count: u32,
    pub done: u32,
}

impl ProjectAnalytics {
    pub fn is_empty(&self) -> bool {
        self.total.is_empty() && self.ticket_count == 0
    }
}

pub fn compute(input: &AnalyticsInput) -> ProjectAnalytics {
    let mut total = UsageTotal::default();
    let mut sources: BTreeMap<Source, UsageTotal> = BTreeMap::new();
    let mut tickets = Vec::new();
    for ticket in &input.tickets {
        let mut usage = UsageTotal::default();
        for entry in ticket.usage.values() {
            let source = match entry.role {
                UsageRole::Implementation => Source::Implementation,
                UsageRole::Review => Source::Review,
            };
            sources.entry(source).or_default().add(&entry.usage);
            usage.add(&entry.usage);
        }
        total.add(&usage);
        if !usage.is_empty() {
            tickets.push(TicketUsage {
                title: ticket.title.clone(),
                usage,
            });
        }
    }
    tickets.sort_by_key(|t| std::cmp::Reverse(t.usage.models.tokens().total()));
    for session in &input.sessions {
        if let (Some(source), Some(usage)) = (session.source, &session.usage) {
            sources.entry(source).or_default().add(usage);
            total.add(usage);
        }
    }
    let by_source = sources.into_iter().filter(|(_, u)| !u.is_empty()).collect();

    let first = input.today - chrono::Days::new(DAYS as u64 - 1);
    let mut days: Vec<Day> = first
        .iter_days()
        .take(DAYS)
        .map(|date| Day {
            date,
            tokens: Tally::default(),
            time: TimeTotal::default(),
            turns: 0,
        })
        .collect();
    for turn in input.sessions.iter().flat_map(|s| &s.turns) {
        let Ok(ix) = usize::try_from((turn.day - first).num_days()) else {
            continue;
        };
        let Some(day) = days.get_mut(ix) else {
            continue;
        };
        day.turns += turn.turns;
        day.time.add(&turn.time);
        if let Some((model, tokens)) = &turn.tokens {
            day.tokens.add(model, *tokens);
        }
    }

    let (stages, lead_time_ms) = stage_times(&input.tickets, input.now);
    ProjectAnalytics {
        total,
        by_source,
        tickets,
        days,
        stages,
        lead_time_ms,
        ticket_count: input.tickets.len() as u32,
        done: input
            .tickets
            .iter()
            .filter(|t| t.stage == Stage::Done)
            .count() as u32,
    }
}

/// Each stage's time over `tickets`' logs, and the average lead time. A
/// ticket's last stage runs until `now`, unless it is Done.
fn stage_times(tickets: &[TicketInput], now: DateTime<Utc>) -> (Vec<StageTime>, Option<u64>) {
    let mut stages: Vec<StageTime> = Stage::ALL
        .into_iter()
        .filter(|s| *s != Stage::Done)
        .map(|stage| StageTime {
            stage,
            total_ms: 0,
            tickets: 0,
        })
        .collect();
    let mut leads = Vec::new();
    for ticket in tickets {
        let log = &ticket.stages;
        let mut spent = [false; Stage::ALL.len()];
        for (ix, entry) in log.iter().enumerate() {
            if entry.stage == Stage::Done {
                continue;
            }
            let end = log
                .get(ix + 1)
                .map_or(ticket.ended_at.unwrap_or(now), |next| next.at);
            let ms = (end - entry.at).num_milliseconds().max(0) as u64;
            if let Some(s) = stages.iter_mut().find(|s| s.stage == entry.stage) {
                s.total_ms += ms;
                if !spent[entry.stage.index()] {
                    spent[entry.stage.index()] = true;
                    s.tickets += 1;
                }
            }
        }
        // Only a log that starts unstarted saw the whole way.
        if let Some(start) = log.first().filter(|e| e.stage.is_unstarted())
            && let Some(done) = log.iter().find(|e| e.stage == Stage::Done)
        {
            leads.push((done.at - start.at).num_milliseconds().max(0) as u64);
        }
    }
    let lead = (!leads.is_empty()).then(|| leads.iter().sum::<u64>() / leads.len() as u64);
    (stages, lead)
}

/// A model's tokens and their cost.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelCost {
    pub model: String,
    pub tokens: TokenCount,
    /// `None` when the model has no public API price, or prices aren't
    /// loaded.
    pub usd: Option<f64>,
}

/// `tally`'s models, most expensive first, then by tokens.
pub fn model_costs(tally: &Tally, prices: Option<&Prices>) -> Vec<ModelCost> {
    let mut costs: Vec<ModelCost> = tally
        .0
        .iter()
        .map(|(model, tokens)| {
            let mut one = Tally::default();
            one.add(model, *tokens);
            ModelCost {
                model: model.clone(),
                tokens: *tokens,
                usd: usd(&one, prices),
            }
        })
        .collect();
    costs.sort_by(|a, b| {
        b.usd
            .unwrap_or(-1.)
            .total_cmp(&a.usd.unwrap_or(-1.))
            .then(b.tokens.total().cmp(&a.tokens.total()))
    });
    costs
}

/// What `tally` costs at public API prices; `None` when none of its models
/// has a price.
pub fn usd(tally: &Tally, prices: Option<&Prices>) -> Option<f64> {
    let value = tally.value(prices?, String::new());
    (value.unpriced.len() < tally.0.len()).then_some(value.amount_usd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;

    const PRICES: &str = r#"{
        "claude-opus-5-5": {"input_cost_per_token": 4e-06, "output_cost_per_token": 2e-05}
    }"#;

    fn count(input: u64, output: u64) -> TokenCount {
        TokenCount {
            input,
            output,
            ..Default::default()
        }
    }

    fn usage(model: &str, tokens: u64, agent_ms: u64) -> UsageTotal {
        let mut models = Tally::default();
        models.add(model, count(tokens, 0));
        UsageTotal {
            models,
            turns: 1,
            time: TimeTotal {
                llm_ms: agent_ms,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn at(day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 10, day, hour, 0, 0).unwrap()
    }

    fn date(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 10, day).unwrap()
    }

    fn ticket(title: &str, stage: Stage, log: &[(Stage, DateTime<Utc>)]) -> TicketInput {
        TicketInput {
            title: title.into(),
            stage,
            usage: BTreeMap::new(),
            stages: log
                .iter()
                .map(|(stage, at)| StageEntry {
                    stage: *stage,
                    at: *at,
                })
                .collect(),
            active_at: at(26, 12),
            ended_at: None,
        }
    }

    fn input(tickets: Vec<TicketInput>, sessions: Vec<SessionInput>) -> AnalyticsInput {
        AnalyticsInput {
            tickets,
            sessions,
            now: at(26, 12),
            today: date(26),
            live: Default::default(),
        }
    }

    #[::core::prelude::v1::test]
    fn sources_add_up_without_counting_ticket_sessions_twice() {
        let mut t = ticket("T", Stage::Done, &[]);
        let role = |role, usage| TicketSessionUsage { role, usage };
        t.usage.insert(
            "impl".into(),
            role(UsageRole::Implementation, usage("m", 100, 10)),
        );
        t.usage
            .insert("rev".into(), role(UsageRole::Review, usage("m", 20, 2)));
        let sessions = vec![
            // The ticket's own session: its ticket already counts it.
            SessionInput {
                source: None,
                usage: Some(usage("m", 100, 10)),
                turns: Vec::new(),
                active_at: at(26, 12),
            },
            SessionInput {
                source: Some(Source::Chats),
                usage: Some(usage("m", 5, 1)),
                turns: Vec::new(),
                active_at: at(26, 12),
            },
            SessionInput {
                source: Some(Source::Automations),
                usage: Some(usage("other", 7, 3)),
                turns: Vec::new(),
                active_at: at(26, 12),
            },
            SessionInput {
                source: Some(Source::Chats),
                usage: None,
                turns: Vec::new(),
                active_at: at(26, 12),
            },
        ];
        let a = compute(&input(vec![t, ticket("Empty", Stage::Todo, &[])], sessions));
        assert_eq!(a.total.models.tokens().total(), 132);
        assert_eq!(a.total.time.agent_ms(), 16);
        let sources: Vec<(Source, u64)> = a
            .by_source
            .iter()
            .map(|(s, u)| (*s, u.models.tokens().total()))
            .collect();
        assert_eq!(
            sources,
            [
                (Source::Implementation, 100),
                (Source::Review, 20),
                (Source::Chats, 5),
                (Source::Automations, 7)
            ]
        );
        assert_eq!(a.tickets.len(), 1);
        assert_eq!(a.tickets[0].usage.models.tokens().total(), 120);
        assert_eq!((a.ticket_count, a.done), (2, 1));
    }

    #[::core::prelude::v1::test]
    fn turns_land_on_their_day_within_the_window() {
        let turn = |day: NaiveDate, tokens: Option<u64>| DayTurn {
            day,
            tokens: tokens.map(|n| ("m".to_string(), count(n, 0))),
            time: TimeTotal {
                tool_ms: 5,
                ..Default::default()
            },
            turns: 1,
        };
        let sessions = vec![SessionInput {
            source: None,
            usage: None,
            turns: vec![
                turn(date(26), Some(10)),
                turn(date(26), None),
                turn(date(1), Some(99)),
                // Before the window.
                turn(date(26) - chrono::Days::new(DAYS as u64), Some(1)),
            ],
            active_at: at(26, 12),
        }];
        let a = compute(&input(Vec::new(), sessions));
        assert_eq!(a.days.len(), DAYS);
        assert_eq!(
            a.days[0].date,
            date(26) - chrono::Days::new(DAYS as u64 - 1)
        );
        let today = a.days.last().unwrap();
        assert_eq!(today.date, date(26));
        assert_eq!(today.turns, 2);
        assert_eq!(today.tokens.tokens().total(), 10);
        assert_eq!(today.time.tool_ms, 10);
        let first = a.days.iter().find(|d| d.date == date(1)).unwrap();
        assert_eq!(first.tokens.tokens().total(), 99);
        let counted: u32 = a.days.iter().map(|d| d.turns).sum();
        assert_eq!(counted, 3);
        assert!(a.total.is_empty());
    }

    #[::core::prelude::v1::test]
    fn a_deleted_ticket_s_last_stage_ends_when_it_was_deleted() {
        let mut t = ticket(
            "Gone",
            Stage::InProgress,
            &[(Stage::InProgress, at(20, 12))],
        );
        t.ended_at = Some(at(21, 12));
        let a = compute(&input(vec![t], Vec::new()));
        let in_progress = a
            .stages
            .iter()
            .find(|s| s.stage == Stage::InProgress)
            .unwrap();
        // A day, not the six to `now`.
        assert_eq!(in_progress.total_ms, 24 * 3_600_000);
    }

    #[::core::prelude::v1::test]
    fn stage_time_runs_to_the_next_stage_or_now() {
        let hour = 3_600_000;
        let done = ticket(
            "Done",
            Stage::Done,
            &[
                (Stage::Todo, at(20, 0)),
                (Stage::InProgress, at(20, 2)),
                (Stage::Done, at(20, 5)),
            ],
        );
        let open = ticket(
            "Open",
            Stage::InProgress,
            &[(Stage::Todo, at(26, 8)), (Stage::InProgress, at(26, 10))],
        );
        // Logged only since it entered Code Review: no lead time.
        let legacy = ticket(
            "Legacy",
            Stage::Done,
            &[(Stage::CodeReview, at(25, 0)), (Stage::Done, at(25, 1))],
        );
        let none = ticket("Unlogged", Stage::Merge, &[]);
        let a = compute(&input(vec![done, open, legacy, none], Vec::new()));
        let time = |stage| a.stages.iter().find(|s| s.stage == stage).unwrap();
        assert_eq!(a.stages.len(), 6);
        assert_eq!(time(Stage::Todo).total_ms, 4 * hour);
        assert_eq!(time(Stage::Todo).tickets, 2);
        assert_eq!(time(Stage::InProgress).total_ms, 5 * hour);
        assert_eq!(time(Stage::CodeReview).total_ms, hour);
        assert_eq!(time(Stage::Merge).tickets, 0);
        assert_eq!(a.lead_time_ms, Some(5 * hour));
    }

    #[::core::prelude::v1::test]
    fn model_costs_rank_priced_models_first() {
        let prices = Prices::parse(PRICES.as_bytes()).unwrap();
        let mut tally = Tally::default();
        tally.add("local", count(5_000_000, 0));
        tally.add("claude-opus-5-5", count(1_000_000, 100_000));
        let costs = model_costs(&tally, Some(&prices));
        assert_eq!(costs[0].model, "claude-opus-5-5");
        assert!((costs[0].usd.unwrap() - 6.).abs() < 1e-9);
        assert_eq!(costs[1].usd, None);
        assert!(model_costs(&tally, None).iter().all(|c| c.usd.is_none()));
        assert_eq!(usd(&tally, None), None);
        let mut local = Tally::default();
        local.add("local", count(1, 1));
        assert_eq!(usd(&local, Some(&prices)), None);
    }
}
