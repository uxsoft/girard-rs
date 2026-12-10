//! The running turn's clock, output tokens and current activity, shown as
//! the transcript's last row while the agent works.

use std::time::{Duration, Instant};

use super::*;

/// Roughly how many characters a token covers, for estimates.
const CHARS_PER_TOKEN: usize = 4;

pub(super) struct TurnProgress {
    started: Instant,
    /// Output tokens of finished model responses.
    reported: u64,
    /// Characters streamed since the last report.
    pending_chars: usize,
    /// Where the turn's time goes.
    pub(super) clock: TurnClock,
    /// Each model response's speed.
    pub(super) responses: ResponseTimer,
}

impl TurnProgress {
    fn new() -> Self {
        let started = Instant::now();
        Self {
            started,
            reported: 0,
            pending_chars: 0,
            clock: TurnClock::new(started),
            responses: ResponseTimer::new(started),
        }
    }

    fn estimate(&self) -> u64 {
        self.pending_chars.div_ceil(CHARS_PER_TOKEN) as u64
    }

    fn tokens(&self) -> u64 {
        self.reported + self.estimate()
    }
}

/// What a turn's time is spent on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Model,
    Tool,
    Waiting,
}

/// Splits a turn's wall-clock time between the model, tools and the user.
pub(super) struct TurnClock {
    phase: Phase,
    since: Instant,
    /// Milliseconds by phase: model, tool, waiting.
    ms: [u64; 3],
}

impl TurnClock {
    fn new(now: Instant) -> Self {
        Self {
            phase: Phase::Model,
            since: now,
            ms: [0; 3],
        }
    }

    pub(super) fn phase(&self) -> Phase {
        self.phase
    }

    /// Counts the time since the last switch towards the phase it ran in.
    pub(super) fn switch(&mut self, phase: Phase, now: Instant) {
        if phase == self.phase {
            return;
        }
        self.close(now);
        self.phase = phase;
    }

    fn close(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.since).as_millis() as u64;
        self.ms[self.phase as usize] += elapsed;
        self.since = now;
    }

    /// The turn's time so far.
    pub(super) fn finish(&mut self, now: Instant) -> TurnTiming {
        self.close(now);
        TurnTiming {
            llm_ms: self.ms[Phase::Model as usize],
            tool_ms: self.ms[Phase::Tool as usize],
            waiting_ms: self.ms[Phase::Waiting as usize],
        }
    }
}

/// A response's measured speed, before it's tied to its provider.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Measured {
    pub output_tokens: u64,
    pub writing_ms: u64,
    pub first_token_ms: Option<u64>,
    pub per_turn: bool,
    /// The model when the count arrived.
    pub model: String,
    pub at: chrono::DateTime<chrono::Utc>,
}

/// Times each model response: from its request to its first streamed
/// token, then to its end. A count covers the responses that streamed since
/// the last one, each up to where the turn moved on from it. A harness that
/// reports output tokens only per turn gets one sample for the turn, over
/// the time its responses streamed.
pub(super) struct ResponseTimer {
    /// When the model was last asked for a response.
    request_start: Option<Instant>,
    /// The process was started for this turn: until it says it's ready, the
    /// wait for a first token is the CLI starting, not the model.
    cold: bool,
    /// The open response's first streamed token.
    first_token: Option<Instant>,
    /// When the turn moved on from the open response (a tool or a question).
    left_at: Option<Instant>,
    /// Streaming time and first-token waits of the responses closed since
    /// the last count.
    spans_ms: u64,
    waits_ms: Vec<u64>,
    /// The harness reported a response's output tokens.
    per_response: bool,
    /// A subagent ran this turn, whose output the turn's total includes.
    nested: bool,
    measured: Vec<Measured>,
}

fn ms(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from).as_millis() as u64
}

/// The middle of `values`, the lower one of an even count.
fn middle(mut values: Vec<u64>) -> Option<u64> {
    values.sort_unstable();
    values.get(values.len().saturating_sub(1) / 2).copied()
}

/// A per-turn total more than this many times what streamed at the top
/// level holds output Girard didn't see, such as a compaction's.
const UNSEEN_OUTPUT_FACTOR: u64 = 4;

impl ResponseTimer {
    fn new(now: Instant) -> Self {
        Self {
            request_start: Some(now),
            cold: false,
            first_token: None,
            left_at: None,
            spans_ms: 0,
            waits_ms: Vec::new(),
            per_response: false,
            nested: false,
            measured: Vec::new(),
        }
    }

    /// The process was started for this turn.
    pub(super) fn set_cold(&mut self) {
        self.cold = true;
    }

    /// The harness said it's ready: the request goes out now.
    pub(super) fn ready(&mut self, now: Instant) {
        if self.first_token.is_none() {
            self.request_start = Some(now);
            self.cold = false;
        }
    }

    /// The model was asked for a new response.
    pub(super) fn request(&mut self, now: Instant) {
        if let Some(left) = self.left_at {
            self.close(left);
        }
        self.request_start = Some(now);
        self.cold = false;
    }

    /// A token streamed in.
    pub(super) fn token(&mut self, now: Instant) {
        if self.first_token.is_none() {
            self.first_token = Some(now);
            self.left_at = None;
        }
    }

    /// The turn moved on to a tool or to the user.
    pub(super) fn leave_model(&mut self, now: Instant) {
        if self.first_token.is_some() && self.left_at.is_none() {
            self.left_at = Some(now);
        }
    }

    /// A subagent's event arrived, or one started.
    pub(super) fn nested(&mut self) {
        self.nested = true;
    }

    /// Ends the open response at `end`.
    fn close(&mut self, end: Instant) {
        let Some(first) = self.first_token.take() else {
            return;
        };
        self.spans_ms += ms(first, end);
        if !self.cold
            && let Some(start) = self.request_start
        {
            self.waits_ms.push(ms(start, first));
        }
        self.left_at = None;
    }

    /// The streaming time and first-token wait since the last count.
    fn take(&mut self, end: Instant) -> (u64, Option<u64>) {
        self.close(self.left_at.unwrap_or(end));
        let spans = std::mem::take(&mut self.spans_ms);
        (spans, middle(std::mem::take(&mut self.waits_ms)))
    }

    /// The harness reported the output tokens of the responses since its
    /// last count.
    pub(super) fn response_end(&mut self, tokens: u64, model: &str, now: Instant) {
        self.per_response = true;
        let (writing_ms, first_token_ms) = self.take(now);
        if crate::speed::measurable(tokens, writing_ms) {
            self.measured.push(Measured {
                output_tokens: tokens,
                writing_ms,
                first_token_ms,
                per_turn: false,
                model: model.to_string(),
                at: chrono::Utc::now(),
            });
        }
        self.cold = false;
        self.request_start = Some(now);
    }

    /// The turn's samples, given its output tokens and an estimate of the
    /// tokens that streamed at the top level: one per counted response, or
    /// one for the whole turn when none was counted.
    pub(super) fn finish(
        &mut self,
        output_tokens: u64,
        streamed: u64,
        model: &str,
        now: Instant,
    ) -> Vec<Measured> {
        // The turn's total is only this model's writing when no subagent ran
        // and it's about what streamed.
        let only_streamed =
            !self.nested && output_tokens <= streamed.saturating_mul(UNSEEN_OUTPUT_FACTOR);
        if !self.per_response && output_tokens > 0 && only_streamed {
            let (writing_ms, first_token_ms) = self.take(now);
            if crate::speed::measurable(output_tokens, writing_ms) {
                self.measured.push(Measured {
                    output_tokens,
                    writing_ms,
                    first_token_ms,
                    per_turn: true,
                    model: model.to_string(),
                    at: chrono::Utc::now(),
                });
            }
        }
        std::mem::take(&mut self.measured)
    }
}

/// Whether `event` is a subagent's.
pub(super) fn from_subagent(event: &agent_core::Event) -> bool {
    use agent_core::Event;
    match event {
        Event::MessageStart { parent_tool_use_id }
        | Event::TextDelta {
            parent_tool_use_id, ..
        }
        | Event::ThinkingDelta {
            parent_tool_use_id, ..
        }
        | Event::OutputTokens {
            parent_tool_use_id, ..
        }
        | Event::Assistant {
            parent_tool_use_id, ..
        }
        | Event::ToolResults {
            parent_tool_use_id, ..
        } => parent_tool_use_id.is_some(),
        _ => false,
    }
}

/// Tools that run a subagent, whose own model and tool calls are counted
/// in their place.
pub(super) fn runs_subagent(name: &str) -> bool {
    matches!(name, "Task" | "Agent")
}

/// What the agent is doing right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activity {
    WaitingForYou,
    Thinking,
    Writing,
    /// Running the named tool.
    Running(String),
    Working,
}

impl Activity {
    pub fn label(&self) -> String {
        match self {
            Self::WaitingForYou => "Waiting for you".into(),
            Self::Thinking => "Thinking".into(),
            Self::Writing => "Writing".into(),
            Self::Running(tool) => format!("Running {tool}"),
            Self::Working => "Working".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnIndicator {
    pub activity: Activity,
    pub elapsed: Duration,
    /// Output tokens so far, estimated until the provider reports them.
    pub tokens: u64,
}

impl Session {
    /// Marks the session busy, starting the turn clock unless it runs.
    pub(super) fn start_busy(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        // A turn of its own reports when it finishes.
        self.background_settling = false;
        self.finish_pending = false;
        self.stop_next_turn = false;
        self.progress.get_or_insert_with(TurnProgress::new);
        if self._clock.is_none() {
            // Redraw so the elapsed time moves, and while the transcript
            // shows, often enough to turn its spinners.
            self._clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    let step = this
                        .read_with(cx, |s, cx| s.clock_step(cx.background_executor().now()))
                        .unwrap_or(Duration::from_secs(1));
                    cx.background_executor().timer(step).await;
                    let ticking = this
                        .update(cx, |s, cx| {
                            if s.busy {
                                cx.notify();
                            }
                            s.busy
                        })
                        .unwrap_or(false);
                    if !ticking {
                        break;
                    }
                }
            }));
        }
    }

    /// How long the busy clock waits between redraws.
    fn clock_step(&self, now: Instant) -> Duration {
        if now.saturating_duration_since(self.last_render) < Duration::from_millis(500) {
            crate::design::SPINNER_STEP
        } else {
            Duration::from_secs(1)
        }
    }

    pub(super) fn end_busy(&mut self) {
        self.busy = false;
        self.progress = None;
        self._clock = None;
        self.open_tools.clear();
    }

    /// Moves the turn clock to what the agent does now.
    pub(super) fn clock_turn(&mut self) {
        if self.progress.is_none() {
            return;
        }
        let phase = if self.has_pending() {
            Phase::Waiting
        } else if !self.open_tools.is_empty() {
            Phase::Tool
        } else {
            Phase::Model
        };
        if let Some(p) = &mut self.progress {
            let now = Instant::now();
            let was = p.clock.phase();
            p.clock.switch(phase, now);
            if phase == Phase::Model && was != Phase::Model {
                p.responses.request(now);
            } else if was == Phase::Model && phase != Phase::Model {
                p.responses.leave_model(now);
            }
        }
    }

    /// A top-level token streamed in.
    pub(super) fn time_token(&mut self) {
        if let Some(p) = &mut self.progress {
            p.responses.token(Instant::now());
        }
    }

    /// The harness said it's ready, as its init does.
    pub(super) fn time_ready(&mut self) {
        self.process_fresh = false;
        if let Some(p) = &mut self.progress {
            p.responses.ready(Instant::now());
        }
    }

    /// A subagent is at work this turn.
    pub(super) fn time_nested(&mut self) {
        if let Some(p) = &mut self.progress {
            p.responses.nested();
        }
    }

    /// The model the session's responses come from now: what the harness
    /// said at its start, unless the model was switched in place since.
    fn current_model(&self) -> String {
        self.init_model
            .clone()
            .or_else(|| self.record.setup.model.clone())
            .unwrap_or_else(|| "unknown".into())
    }

    /// The harness counted top-level output tokens.
    pub(super) fn time_response_end(&mut self, tokens: u64) {
        let model = self.current_model();
        if let Some(p) = &mut self.progress {
            p.responses.response_end(tokens, &model, Instant::now());
        }
    }

    /// The turn's speed samples, ending its response timer.
    pub(super) fn finish_response_timer(
        &mut self,
        output_tokens: u64,
    ) -> Vec<crate::speed::SpeedSample> {
        self.process_fresh = false;
        let model = self.current_model();
        let Some(p) = &mut self.progress else {
            return Vec::new();
        };
        // What streamed since the last count: the whole turn for harnesses
        // that count only per turn.
        let streamed = p.estimate();
        let measured = p
            .responses
            .finish(output_tokens, streamed, &model, Instant::now());
        measured
            .into_iter()
            .map(|m| crate::speed::SpeedSample {
                at: m.at,
                day: crate::speed::SpeedSample::local_day(m.at),
                provider: self.process_provider.clone(),
                provider_name: String::new(),
                model: m.model,
                harness: self.process_harness,
                output_tokens: m.output_tokens,
                writing_ms: m.writing_ms,
                first_token_ms: m.first_token_ms,
                per_turn: m.per_turn,
            })
            .collect()
    }

    /// The running turn's time split, ending its clock.
    pub(super) fn finish_turn_clock(&mut self) -> Option<TurnTiming> {
        self.clock_turn();
        self.progress
            .as_mut()
            .map(|p| p.clock.finish(Instant::now()))
    }

    /// Counts streamed characters towards the token estimate.
    pub(super) fn count_streamed(&mut self, chars: usize) {
        if let Some(p) = &mut self.progress {
            p.pending_chars += chars;
        }
    }

    /// The provider's count replaces the estimate for what it covers; the
    /// larger of the two keeps the number from going down.
    pub(super) fn count_reported(&mut self, tokens: u64) {
        if let Some(p) = &mut self.progress {
            p.reported += tokens.max(p.estimate());
            p.pending_chars = 0;
        }
    }

    pub(super) fn indicator_visible(&self) -> bool {
        self.busy && self.progress.is_some() && !self.read_only()
    }

    /// The working row's contents, while the agent works.
    pub fn turn_indicator(&self) -> Option<TurnIndicator> {
        if !self.indicator_visible() {
            return None;
        }
        let progress = self.progress.as_ref()?;
        Some(TurnIndicator {
            activity: self.activity(),
            elapsed: progress.started.elapsed(),
            tokens: progress.tokens(),
        })
    }

    fn activity(&self) -> Activity {
        if self.has_pending() {
            return Activity::WaitingForYou;
        }
        let last = self.record.items.len().checked_sub(1);
        if last.is_some() && last == self.streaming_thinking {
            return Activity::Thinking;
        }
        if last.is_some() && last == self.streaming_text {
            return Activity::Writing;
        }
        self.record
            .items
            .iter()
            .rev()
            .take_while(|item| {
                !matches!(
                    item,
                    ChatItem::User { .. } | ChatItem::ImplementationRequest { .. }
                )
            })
            .find_map(|item| match item {
                ChatItem::Tool {
                    name, result: None, ..
                } => Some(Activity::Running(tool_label(name).to_string())),
                _ => None,
            })
            .unwrap_or(Activity::Working)
    }
}

/// A tool's name without its `mcp__<server>__` prefix.
fn tool_label(name: &str) -> &str {
    tool_parts(name).1
}

/// A tool's MCP server, if it has one, and its name without the
/// `mcp__<server>__` prefix.
pub(crate) fn tool_parts(name: &str) -> (Option<&str>, &str) {
    match name.strip_prefix("mcp__") {
        Some(rest) => match rest.split_once("__") {
            Some((server, tool)) => (Some(server), tool),
            None => (None, rest),
        },
        None => (None, name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn turn_clock_splits_time_by_phase() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut clock = TurnClock::new(start);
        clock.switch(Phase::Tool, at(100));
        clock.switch(Phase::Tool, at(150));
        clock.switch(Phase::Waiting, at(400));
        clock.switch(Phase::Tool, at(1400));
        clock.switch(Phase::Model, at(1500));
        assert_eq!(
            clock.finish(at(1700)),
            TurnTiming {
                llm_ms: 300,
                tool_ms: 400,
                waiting_ms: 1000,
            }
        );
    }

    fn got(measured: Vec<Measured>) -> Vec<(u64, u64, Option<u64>, bool, String)> {
        measured
            .into_iter()
            .map(|m| {
                (
                    m.output_tokens,
                    m.writing_ms,
                    m.first_token_ms,
                    m.per_turn,
                    m.model,
                )
            })
            .collect()
    }

    #[::core::prelude::v1::test]
    fn responses_are_timed_from_their_first_token() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut timer = ResponseTimer::new(start);
        timer.token(at(1_000));
        timer.token(at(1_500));
        timer.response_end(200, "sonnet", at(3_000));
        // A tool runs, then the model is asked again, now another model.
        timer.request(at(5_000));
        timer.token(at(5_400));
        timer.response_end(100, "haiku", at(6_400));
        // Too short to say anything.
        timer.token(at(6_500));
        timer.response_end(10, "haiku", at(7_000));
        assert_eq!(
            got(timer.finish(310, 100, "haiku", at(7_100))),
            vec![
                (200, 2_000, Some(1_000), false, "sonnet".into()),
                (100, 1_000, Some(400), false, "haiku".into())
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn a_late_count_ends_where_the_turn_moved_on() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut timer = ResponseTimer::new(start);
        timer.token(at(1_000));
        // A tool starts; its count arrives while it runs.
        timer.leave_model(at(3_000));
        timer.response_end(200, "m", at(9_000));
        assert_eq!(
            got(timer.finish(200, 100, "m", at(9_500))),
            vec![(200, 2_000, Some(1_000), false, "m".into())]
        );
    }

    #[::core::prelude::v1::test]
    fn a_count_for_two_responses_covers_both() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut timer = ResponseTimer::new(start);
        timer.token(at(1_000));
        timer.leave_model(at(2_000));
        timer.request(at(5_000));
        timer.token(at(5_500));
        timer.response_end(400, "m", at(7_500));
        assert_eq!(
            got(timer.finish(400, 100, "m", at(8_000))),
            vec![(400, 3_000, Some(500), false, "m".into())]
        );
    }

    #[::core::prelude::v1::test]
    fn a_cold_start_waits_from_the_harness_being_ready() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Without a ready signal, the first wait is unknown.
        let mut timer = ResponseTimer::new(start);
        timer.set_cold();
        timer.token(at(8_000));
        timer.response_end(200, "m", at(9_000));
        timer.request(at(10_000));
        timer.token(at(10_500));
        timer.response_end(200, "m", at(11_500));
        let firsts: Vec<Option<u64>> = got(timer.finish(400, 100, "m", at(12_000)))
            .into_iter()
            .map(|g| g.2)
            .collect();
        assert_eq!(firsts, vec![None, Some(500)]);
        // Ready after starting: the wait starts there.
        let mut timer = ResponseTimer::new(start);
        timer.set_cold();
        timer.ready(at(7_000));
        timer.token(at(8_000));
        timer.response_end(200, "m", at(9_000));
        assert_eq!(
            got(timer.finish(200, 100, "m", at(9_100)))[0].2,
            Some(1_000)
        );
    }

    #[::core::prelude::v1::test]
    fn turns_without_response_counts_make_one_sample() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut timer = ResponseTimer::new(start);
        timer.token(at(500));
        timer.leave_model(at(1_500));
        timer.request(at(4_000));
        timer.token(at(5_000));
        assert_eq!(
            got(timer.finish(300, 100, "m", at(7_000))),
            vec![(300, 3_000, Some(500), true, "m".into())]
        );
    }

    #[::core::prelude::v1::test]
    fn per_turn_totals_with_unseen_output_are_not_measured() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let streamed = |nested: bool, total: u64| {
            let mut timer = ResponseTimer::new(start);
            if nested {
                timer.nested();
            }
            timer.token(at(500));
            timer.finish(total, 100, "m", at(4_500)).len()
        };
        assert_eq!(streamed(false, 300), 1);
        // A subagent wrote some of it.
        assert_eq!(streamed(true, 300), 0);
        // Far more than streamed, as a compaction's would be.
        assert_eq!(streamed(false, 5_000), 0);
    }

    #[::core::prelude::v1::test]
    fn a_turn_without_tokens_has_no_sample() {
        let start = Instant::now();
        let mut timer = ResponseTimer::new(start);
        assert!(
            timer
                .finish(500, 500, "m", start + Duration::from_secs(3))
                .is_empty()
        );
        let mut timer = ResponseTimer::new(start);
        timer.token(start);
        assert!(
            timer
                .finish(0, 500, "m", start + Duration::from_secs(3))
                .is_empty()
        );
    }

    #[::core::prelude::v1::test]
    fn tool_labels_drop_mcp_prefixes() {
        assert_eq!(tool_label("Bash"), "Bash");
        assert_eq!(tool_label("mcp__figma__use_figma"), "use_figma");
        assert_eq!(tool_label("mcp__solo"), "solo");
        assert_eq!(
            tool_parts("mcp__github__get_me"),
            (Some("github"), "get_me")
        );
        assert_eq!(tool_parts("Read"), (None, "Read"));
    }
}
