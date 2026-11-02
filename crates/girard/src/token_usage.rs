//! The tokens a session or a ticket used, and what they would cost at public
//! API prices. Claude Code and Codex are counted from their own logs, which
//! include subagents; other harnesses, and conversations whose logs are gone,
//! from Girard's turn footers.

use std::collections::BTreeMap;

use agent_core::HarnessKind;
use gpui_kit::component::{ActiveTheme as _, tooltip::Tooltip, v_flex};
use gpui_kit::*;
use providers::api_cost::{self, Prices, Tally, TokenCount};
use serde::{Deserialize, Serialize};

use crate::{
    store::{ChatItem, SessionRecord, TurnTiming},
    text::human_tokens,
};

/// A session's token use, saved with it and copied onto its ticket.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageTotal {
    /// Tokens by model.
    #[serde(default)]
    pub models: Tally,
    /// Model turns counted.
    #[serde(default)]
    pub turns: u32,
    /// Turns the harness reported no token counts for.
    #[serde(default)]
    pub unreported_turns: u32,
    /// Some of it was counted from Girard's turn footers rather than the
    /// harness's own logs.
    #[serde(default)]
    pub from_turn_records: bool,
    /// Where the turns' time went.
    #[serde(default)]
    pub time: TimeTotal,
}

impl UsageTotal {
    pub fn add(&mut self, other: &UsageTotal) {
        self.models.merge(&other.models);
        self.turns += other.turns;
        self.unreported_turns += other.unreported_turns;
        self.from_turn_records |= other.from_turn_records;
        self.time.add(&other.time);
    }

    pub fn is_empty(&self) -> bool {
        self.turns == 0 && self.models.0.is_empty()
    }

    /// Whether this replaces `previous`: not when only Girard's turn records
    /// are left of a total the harness's logs counted, as when the CLI
    /// cleaned up its old logs.
    pub fn replaces(&self, previous: Option<&UsageTotal>) -> bool {
        match previous {
            None => true,
            Some(previous) if previous == self => false,
            Some(previous) => {
                !(self.from_turn_records
                    && !previous.from_turn_records
                    && self.models.tokens().total() < previous.models.tokens().total())
            }
        }
    }
}

/// Turns' wall-clock time, from Girard's turn footers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeTotal {
    /// The model thinking and writing.
    #[serde(default)]
    pub llm_ms: u64,
    /// Tools running.
    #[serde(default)]
    pub tool_ms: u64,
    /// Waiting for the user to answer a permission, question or plan.
    #[serde(default)]
    pub waiting_ms: u64,
    /// Turns from before Girard split their time, waiting included.
    #[serde(default)]
    pub unsplit_ms: u64,
}

impl TimeTotal {
    pub fn add(&mut self, other: &TimeTotal) {
        self.llm_ms += other.llm_ms;
        self.tool_ms += other.tool_ms;
        self.waiting_ms += other.waiting_ms;
        self.unsplit_ms += other.unsplit_ms;
    }

    /// The agent's working time: the model and tools, and turns whose
    /// time wasn't split.
    pub fn agent_ms(&self) -> u64 {
        self.llm_ms + self.tool_ms + self.unsplit_ms
    }

    pub(crate) fn turn(&mut self, duration_ms: u64, timing: Option<&TurnTiming>) {
        match timing {
            Some(t) => {
                self.llm_ms += t.llm_ms;
                self.tool_ms += t.tool_ms;
                self.waiting_ms += t.waiting_ms;
            }
            None => self.unsplit_ms += duration_ms,
        }
    }
}

/// What a session was to its ticket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UsageRole {
    Implementation,
    Review,
}

impl UsageRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Implementation => "Implementation",
            Self::Review => "Code review",
        }
    }
}

/// One session's share of a ticket's total.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketSessionUsage {
    pub role: UsageRole,
    pub usage: UsageTotal,
}

/// A turn footer's counts.
#[derive(Clone, Debug)]
pub(crate) struct Turn {
    harness: HarnessKind,
    pub model: String,
    pub tokens: TokenCount,
}

/// What turn footer `item` of `record` counted: `None` when the turn used
/// nothing, `Some(None)` when it reported no counts.
pub(crate) fn footer_turn(item: &ChatItem, record: &SessionRecord) -> Option<Option<Turn>> {
    let ChatItem::Result {
        is_error,
        num_turns,
        input_tokens,
        output_tokens,
        cached_tokens,
        model,
        harness,
        ..
    } = item
    else {
        return None;
    };
    let reported = *input_tokens > 0 || *output_tokens > 0;
    // A turn that failed before the model ran used nothing.
    if *num_turns == 0 || !reported && *is_error {
        return None;
    }
    Some(reported.then(|| {
        Turn {
            harness: harness.unwrap_or(record.setup.harness),
            model: model
                .clone()
                .or_else(|| record.setup.model.clone())
                .unwrap_or_else(|| "unknown".into()),
            tokens: TokenCount {
                input: input_tokens.saturating_sub(*cached_tokens),
                output: *output_tokens,
                cache_read: *cached_tokens,
                ..Default::default()
            },
        }
    }))
}

/// What [`tally`] reads of a session, taken on the UI thread.
#[derive(Clone, Debug)]
pub struct UsageInput {
    conversations: Vec<(HarnessKind, String)>,
    /// `None` for a turn that reported no counts.
    turns: Vec<Option<Turn>>,
    time: TimeTotal,
}

impl UsageInput {
    pub fn of(record: &SessionRecord) -> Self {
        let conversations = record.all_conversations();
        let mut time = TimeTotal::default();
        // Turn footers, which a transcript not loaded keeps in its digest.
        for item in record.items.results() {
            if let ChatItem::Result {
                duration_ms,
                timing,
                ..
            } = item
            {
                time.turn(*duration_ms, timing.as_ref());
            }
        }
        let turns = record
            .items
            .results()
            .filter_map(|item| footer_turn(item, record))
            .collect();
        Self {
            conversations,
            turns,
            time,
        }
    }
}

/// The session's token use. Blocking: it reads the harnesses' logs.
pub fn tally(input: &UsageInput) -> UsageTotal {
    tally_with(input, |harness, ids| match harness {
        HarnessKind::ClaudeCode => api_cost::claude_code_conversations_tally(ids),
        HarnessKind::Codex => api_cost::codex_threads_tally(ids),
        HarnessKind::CopilotCli => api_cost::copilot_sessions_tally(ids),
    })
}

fn tally_with(
    input: &UsageInput,
    logs: impl Fn(HarnessKind, &[&str]) -> Option<Tally>,
) -> UsageTotal {
    let mut total = UsageTotal {
        time: input.time.clone(),
        ..Default::default()
    };
    for harness in HarnessKind::ALL {
        // Unreported turns can't be told apart by harness; the session's
        // own harness is the best guess.
        let turns: Vec<&Option<Turn>> = input
            .turns
            .iter()
            .filter(|t| {
                t.as_ref()
                    .map_or(harness == input_harness(input), |t| t.harness == harness)
            })
            .collect();
        let ids: Vec<&str> = input
            .conversations
            .iter()
            .filter(|(h, _)| *h == harness)
            .map(|(_, id)| id.as_str())
            .collect();
        let logged = (!ids.is_empty()).then(|| logs(harness, &ids)).flatten();
        total.turns += turns.len() as u32;
        match logged {
            Some(tally) => {
                if tally.tokens().total() == 0 {
                    total.unreported_turns += turns.len() as u32;
                }
                total.models.merge(&tally);
            }
            None => {
                for turn in &turns {
                    match turn {
                        Some(turn) => total.models.add(&turn.model, turn.tokens),
                        None => total.unreported_turns += 1,
                    }
                }
                total.from_turn_records |= !turns.is_empty();
            }
        }
    }
    total
}

/// The harness of the session's latest conversation, for its unreported turns.
fn input_harness(input: &UsageInput) -> HarnessKind {
    input
        .conversations
        .last()
        .map(|(h, _)| *h)
        .or_else(|| input.turns.iter().flatten().last().map(|t| t.harness))
        .unwrap_or_default()
}

/// A total as one line, with the details for its tooltip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageLine {
    pub text: String,
    pub tooltip: String,
}

impl UsageLine {
    /// The line as a small muted label, its details in a tooltip.
    pub fn label(&self, id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
        self.label_of(self.text.clone(), id, cx)
    }

    /// The line without its units, `412k · ~$1.84`, for tight rows: the
    /// tooltip still has them.
    pub fn compact_text(&self) -> String {
        self.text.replace(" tokens", "").replace(" est.", "")
    }

    /// [`Self::label`] of [`Self::compact_text`].
    pub fn compact_label(&self, id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
        self.label_of(self.compact_text(), id, cx)
    }

    fn label_of(&self, text: String, id: impl Into<ElementId>, cx: &App) -> Stateful<Div> {
        let tooltip = self.tooltip.clone();
        div()
            .id(id)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .truncate()
            .child(text)
            .tooltip(move |window, cx| {
                let lines: Vec<SharedString> =
                    tooltip.lines().map(|l| l.to_string().into()).collect();
                Tooltip::element(move |_, _| {
                    v_flex().max_w(px(360.)).children(
                        lines
                            .iter()
                            .map(|line| div().min_h(px(8.)).child(line.clone())),
                    )
                })
                .build(window, cx)
            })
    }
}

/// `total` priced with `prices`; `None` when nothing was used yet.
pub fn summary(total: &UsageTotal, prices: Option<&Prices>) -> Option<UsageLine> {
    if total.is_empty() {
        return None;
    }
    let tokens = total.models.tokens();
    if tokens.total() == 0 {
        return Some(UsageLine {
            text: "Usage not reported".into(),
            tooltip:
                "The harness or model didn't report token counts, so tokens and cost are unknown."
                    .into(),
        });
    }
    let (text, notes) = headline(total, prices);
    let mut tooltip = vec![breakdown(tokens)];
    tooltip.extend(notes);
    tooltip.push(
        if total.from_turn_records {
            "Counted from Girard's turn records."
        } else {
            "Counted from the harness's own logs, subagents included."
        }
        .into(),
    );
    Some(UsageLine {
        text,
        tooltip: tooltip.join("\n"),
    })
}

/// The ticket's total over its sessions, each listed in the tooltip.
pub fn ticket_summary(
    usage: &BTreeMap<String, TicketSessionUsage>,
    prices: Option<&Prices>,
) -> Option<UsageLine> {
    let mut total = UsageTotal::default();
    for entry in usage.values() {
        total.add(&entry.usage);
    }
    let mut line = summary(&total, prices)?;
    if usage.len() > 1 || usage.values().any(|e| e.role == UsageRole::Review) {
        let mut parts: Vec<_> = usage.values().collect();
        parts.sort_by_key(|e| e.role == UsageRole::Review);
        let mut lines: Vec<String> = parts
            .into_iter()
            .filter_map(|e| {
                let part = summary(&e.usage, prices)?;
                Some(format!("{}: {}", e.role.label(), part.text))
            })
            .collect();
        lines.push(String::new());
        lines.push(line.tooltip);
        line.tooltip = lines.join("\n");
    }
    Some(line)
}

/// `4.2M tokens · ~$3.18 est.`, and what qualifies it.
fn headline(total: &UsageTotal, prices: Option<&Prices>) -> (String, Vec<String>) {
    let (cost, notes) = cost(total, prices);
    (format!("{} · {cost}", tokens_text(total)), notes)
}

/// `4.2M tokens`, `≥` when some turns reported nothing.
pub fn tokens_text(total: &UsageTotal) -> String {
    format!(
        "{}{} tokens",
        if total.unreported_turns > 0 {
            "≥"
        } else {
            ""
        },
        human_tokens(total.models.tokens().total())
    )
}

/// `~$3.18 est.` at public API prices, and what qualifies it.
pub fn cost(total: &UsageTotal, prices: Option<&Prices>) -> (String, Vec<String>) {
    let mut notes = Vec::new();
    let partial = total.unreported_turns > 0;
    if partial {
        let n = total.unreported_turns;
        notes.push(format!(
            "{} reported no usage; the total counts the rest.",
            crate::text::count(n as usize, "turn", "turns")
        ));
    }
    let cost = match prices {
        None => {
            notes.push("API prices couldn't be loaded, so the cost is unknown.".into());
            "cost unknown".to_string()
        }
        Some(prices) => {
            let value = total.models.value(prices, String::new());
            if value.unpriced.len() == total.models.0.len() {
                notes.push(format!(
                    "No public API price for {}, so the cost is unknown.",
                    value.unpriced.join(", ")
                ));
                "cost unknown".to_string()
            } else {
                if !value.unpriced.is_empty() {
                    notes.push(format!(
                        "Excludes {} (no public API price).",
                        value.unpriced.join(", ")
                    ));
                }
                notes.push(
                    "Estimated at public API prices (LiteLLM's price list); subscriptions are billed differently."
                        .into(),
                );
                let plus = if partial || !value.unpriced.is_empty() {
                    "+"
                } else {
                    ""
                };
                if value.amount_usd < 0.01 {
                    format!("<$0.01{plus} est.")
                } else {
                    format!("~{}{plus} est.", providers::money(value.amount_usd, "USD"))
                }
            }
        }
    };
    (cost, notes)
}

pub(crate) fn breakdown(t: TokenCount) -> String {
    format!(
        "Input {} · output {} · cache read {} · cache write {}",
        human_tokens(t.input),
        human_tokens(t.output),
        human_tokens(t.cache_read),
        human_tokens(t.cache_write + t.cache_write_1h)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord};

    const PRICES: &str = r#"{
        "claude-opus-5-5": {"input_cost_per_token": 4e-06, "output_cost_per_token": 2e-05,
            "cache_read_input_token_cost": 2e-07},
        "gpt-6.1-sol": {"input_cost_per_token": 2e-06, "output_cost_per_token": 1e-05}
    }"#;

    fn prices() -> Prices {
        Prices::parse(PRICES.as_bytes()).unwrap()
    }

    #[::core::prelude::v1::test]
    fn the_compact_line_drops_units_and_keeps_qualifiers() {
        let compact = |text: &str| {
            UsageLine {
                text: text.into(),
                tooltip: String::new(),
            }
            .compact_text()
        };
        assert_eq!(compact("412k tokens · ~$1.84 est."), "412k · ~$1.84");
        assert_eq!(compact("≥4.2M tokens · ~$3.18 est."), "≥4.2M · ~$3.18");
        assert_eq!(compact("96k tokens · cost unknown"), "96k · cost unknown");
        assert_eq!(compact("Usage not reported"), "Usage not reported");
    }

    fn footer(input: u64, output: u64, cached: u64, model: Option<&str>) -> ChatItem {
        on(None, input, output, cached, model)
    }

    /// A footer of a turn `harness` ran.
    fn on(
        harness: Option<HarnessKind>,
        input: u64,
        output: u64,
        cached: u64,
        model: Option<&str>,
    ) -> ChatItem {
        ChatItem::Result {
            is_error: false,
            duration_ms: 1,
            num_turns: 1,
            input_tokens: input,
            output_tokens: output,
            cached_tokens: cached,
            at: None,
            model: model.map(Into::into),
            harness,
            timing: None,
        }
    }

    fn record(harness: HarnessKind, items: Vec<ChatItem>) -> SessionRecord {
        let project = ProjectRecord::new("p".into(), "/p".into());
        let mut r = SessionRecord::new(
            &project,
            AgentSetup {
                harness,
                model: Some("claude-opus-5-5".into()),
                ..Default::default()
            },
        );
        r.items = crate::transcript::Transcript::from(items);
        r
    }

    fn count(input: u64, output: u64) -> TokenCount {
        TokenCount {
            input,
            output,
            ..Default::default()
        }
    }

    #[::core::prelude::v1::test]
    fn turn_time_adds_up_split_and_unsplit() {
        let mut timed = footer(10, 1, 0, None);
        if let ChatItem::Result {
            duration_ms,
            timing,
            ..
        } = &mut timed
        {
            *duration_ms = 9_000;
            *timing = Some(TurnTiming {
                llm_ms: 4_000,
                tool_ms: 3_000,
                waiting_ms: 2_000,
            });
        }
        let mut old = footer(10, 1, 0, None);
        if let ChatItem::Result { duration_ms, .. } = &mut old {
            *duration_ms = 5_000;
        }
        let r = record(HarnessKind::CopilotCli, vec![old, timed]);
        let total = tally_with(&UsageInput::of(&r), |_, _| None);
        let expected = TimeTotal {
            llm_ms: 4_000,
            tool_ms: 3_000,
            waiting_ms: 2_000,
            unsplit_ms: 5_000,
        };
        assert_eq!(total.time, expected);
        assert_eq!(total.time.agent_ms(), 12_000);
        let mut twice = total.clone();
        twice.add(&total);
        assert_eq!(twice.time.unsplit_ms, 10_000);
        // Totals saved before time was counted still load.
        let mut json = serde_json::to_value(&total).unwrap();
        json.as_object_mut().unwrap().remove("time");
        let loaded: UsageTotal = serde_json::from_value(json).unwrap();
        assert_eq!(loaded.time, TimeTotal::default());
    }

    #[::core::prelude::v1::test]
    fn harness_logs_win_and_turn_records_fill_in() {
        let mut r = record(
            HarnessKind::ClaudeCode,
            vec![footer(100, 10, 0, None), footer(0, 0, 0, None)],
        );
        r.harness_session_id = Some("c1".into());
        let logged = |_: HarnessKind, ids: &[&str]| {
            (ids == ["c1"]).then(|| {
                let mut t = Tally::default();
                t.add("claude-opus-5-5", count(1_000, 50));
                t.add("claude-haiku-4-5", count(10, 5));
                t
            })
        };
        let total = tally_with(&UsageInput::of(&r), logged);
        assert_eq!(total.turns, 2);
        assert_eq!(total.unreported_turns, 0);
        assert!(!total.from_turn_records);
        assert_eq!(total.models.tokens().total(), 1_065);

        // Without the log the footers count, and the empty one is unreported.
        let total = tally_with(&UsageInput::of(&r), |_, _| None);
        assert!(total.from_turn_records);
        assert_eq!(total.unreported_turns, 1);
        assert_eq!(total.models.0["claude-opus-5-5"], count(100, 10));
    }

    #[::core::prelude::v1::test]
    fn retried_conversations_on_other_harnesses_add_up() {
        let mut r = record(
            HarnessKind::Codex,
            vec![
                on(
                    Some(HarnessKind::CopilotCli),
                    40,
                    4,
                    10,
                    Some("gpt-6.1-sol"),
                ),
                on(Some(HarnessKind::Codex), 1, 1, 0, Some("gpt-6.1-sol")),
            ],
        );
        r.conversations = vec![
            (HarnessKind::CopilotCli, "a".into()),
            (HarnessKind::Codex, "b".into()),
        ];
        let total = tally_with(&UsageInput::of(&r), |h, ids| {
            (h == HarnessKind::Codex && ids == ["b"]).then(|| {
                let mut t = Tally::default();
                t.add("gpt-6.1-sol", count(500, 50));
                t
            })
        });
        assert_eq!(total.turns, 2);
        let gpt = total.models.0["gpt-6.1-sol"];
        assert_eq!(
            gpt,
            TokenCount {
                input: 530,
                output: 54,
                cache_read: 10,
                ..Default::default()
            }
        );
    }

    #[::core::prelude::v1::test]
    fn failed_turns_without_counts_are_not_unreported() {
        let mut failed = footer(0, 0, 0, None);
        if let ChatItem::Result { is_error, .. } = &mut failed {
            *is_error = true;
        }
        let r = record(HarnessKind::CopilotCli, vec![failed]);
        assert!(tally_with(&UsageInput::of(&r), |_, _| None).is_empty());
    }

    fn total(models: &[(&str, TokenCount)], turns: u32, unreported: u32) -> UsageTotal {
        let mut t = Tally::default();
        for (m, c) in models {
            t.add(m, *c);
        }
        UsageTotal {
            models: t,
            turns,
            unreported_turns: unreported,
            ..Default::default()
        }
    }

    #[::core::prelude::v1::test]
    fn summaries_say_what_is_estimated_or_unknown() {
        let p = prices();
        assert_eq!(summary(&UsageTotal::default(), Some(&p)), None);

        let none = summary(&total(&[], 2, 2), Some(&p)).unwrap();
        assert_eq!(none.text, "Usage not reported");

        let opus = ("claude-opus-5-5", count(1_000_000, 100_000));
        let line = summary(&total(&[opus], 3, 0), Some(&p)).unwrap();
        assert_eq!(line.text, "1.1M tokens · ~$6.00 est.");
        assert!(line.tooltip.contains("Estimated at public API prices"));
        assert!(line.tooltip.contains("own logs"));

        let line = summary(&total(&[opus], 3, 0), None).unwrap();
        assert_eq!(line.text, "1.1M tokens · cost unknown");

        let local = ("my-local-model", count(10, 10));
        let line = summary(&total(&[local], 1, 0), Some(&p)).unwrap();
        assert_eq!(line.text, "20 tokens · cost unknown");
        assert!(
            line.tooltip
                .contains("No public API price for my-local-model")
        );

        let line = summary(&total(&[opus, local], 3, 1), Some(&p)).unwrap();
        assert!(line.text.starts_with('≥'), "{}", line.text);
        assert!(line.text.ends_with("~$6.00+ est."), "{}", line.text);
        assert!(line.tooltip.contains("Excludes my-local-model"));
        assert!(line.tooltip.contains("1 turn reported no usage"));

        let tiny = ("claude-opus-5-5", count(10, 10));
        let line = summary(&total(&[tiny], 1, 0), Some(&p)).unwrap();
        assert_eq!(line.text, "20 tokens · <$0.01 est.");
    }

    #[::core::prelude::v1::test]
    fn ticket_totals_add_their_sessions() {
        let p = prices();
        let opus = ("claude-opus-5-5", count(500_000, 50_000));
        let usage = BTreeMap::from([
            (
                "s1".to_string(),
                TicketSessionUsage {
                    role: UsageRole::Implementation,
                    usage: total(&[opus], 2, 0),
                },
            ),
            (
                "s0".to_string(),
                TicketSessionUsage {
                    role: UsageRole::Review,
                    usage: total(&[opus], 1, 0),
                },
            ),
        ]);
        let line = ticket_summary(&usage, Some(&p)).unwrap();
        assert_eq!(line.text, "1.1M tokens · ~$6.00 est.");
        let first = line.tooltip.lines().next().unwrap();
        assert!(first.starts_with("Implementation: 550"), "{first}");
        assert!(line.tooltip.contains("Code review: 550"));
        assert_eq!(ticket_summary(&BTreeMap::new(), Some(&p)), None);
    }

    #[::core::prelude::v1::test]
    fn logs_that_vanished_keep_the_earlier_total() {
        let opus = ("claude-opus-5-5", count(1_000, 10));
        let logged = total(&[opus], 2, 0);
        let mut footers = total(&[("claude-opus-5-5", count(100, 10))], 3, 0);
        footers.from_turn_records = true;
        assert!(!footers.replaces(Some(&logged)));
        assert!(footers.replaces(None));
        assert!(total(&[opus], 3, 0).replaces(Some(&logged)));
        assert!(!logged.replaces(Some(&logged)));
    }
}
