//! What the session has used: the meter line the model sees after each tool
//! round, the usage log Girard's analytics read, and each turn's totals.

use std::{io::Write as _, path::PathBuf, time::Instant};

use model_gateway::ir;
use providers::api_cost::{TokenCount, loaded_prices};
use serde::{Deserialize, Serialize};

/// Tokens used, split the way they are priced.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    /// Uncached input.
    pub input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub output: u64,
}

impl Totals {
    pub fn of(usage: &ir::Usage) -> Self {
        Self {
            input: usage
                .input
                .saturating_sub(usage.cache_read)
                .saturating_sub(usage.cache_write),
            cache_read: usage.cache_read,
            cache_write: usage.cache_write,
            output: usage.output,
        }
    }

    pub fn add(&mut self, other: Totals) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.output += other.output;
    }

    /// Every prompt token, cached or not.
    pub fn prompt(&self) -> u64 {
        self.input + self.cache_read + self.cache_write
    }

    pub fn usage(&self) -> agent_core::Usage {
        agent_core::Usage {
            input_tokens: self.input,
            output_tokens: self.output,
            cache_read_input_tokens: self.cache_read,
            cache_creation_input_tokens: self.cache_write,
        }
    }

    fn tokens(&self) -> TokenCount {
        TokenCount {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            cache_write_1h: 0,
        }
    }
}

/// The price of `tokens` of `model` at list prices; 0 when unknown.
pub fn cost(model: &str, tokens: Totals) -> f64 {
    loaded_prices()
        .and_then(|prices| prices.get(model))
        .map_or(0., |price| tokens.tokens().cost(price))
}

/// The session's running totals.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Meter {
    /// Model requests so far.
    pub requests: u64,
    pub totals: Totals,
    /// Estimated cost so far, in USD.
    pub cost: f64,
    /// Prompt tokens of the latest request: what the context holds.
    pub context: u64,
    /// Seconds spent in earlier processes of the session.
    pub earlier_secs: f64,
    #[serde(skip)]
    started: Option<Instant>,
}

impl Meter {
    pub fn start(&mut self) {
        self.started = Some(Instant::now());
    }

    fn elapsed_secs(&self) -> f64 {
        self.earlier_secs + self.started.map_or(0., |s| s.elapsed().as_secs_f64())
    }

    /// Counts one request's `usage` of `model`, appending it to `log`.
    pub fn record(&mut self, model: &str, usage: &ir::Usage, log: Option<&PathBuf>) {
        let totals = Totals::of(usage);
        self.requests += 1;
        self.totals.add(totals);
        self.cost += cost(model, totals);
        self.context = usage.input + usage.output;
        if let Some(log) = log {
            let line = serde_json::json!({
                "model": model,
                "input": totals.input,
                "output": totals.output,
                "cache_read": totals.cache_read,
                "cache_write": totals.cache_write,
            });
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .and_then(|mut f| writeln!(f, "{line}"));
            if let Err(e) = written {
                tracing::warn!("writing {}: {e}", log.display());
            }
        }
    }

    /// The line after each tool result: turn, context, tokens, cost, time.
    pub fn footer(&self) -> String {
        format!(
            "[girard] turn {} | context {} tokens | in {} (cached {}) out {} | ${:.2} | {:.1} min",
            self.requests,
            short(self.context),
            short(self.totals.prompt()),
            short(self.totals.cache_read),
            short(self.totals.output),
            self.cost,
            self.elapsed_secs() / 60.,
        )
    }

    /// For [`Self::earlier_secs`] when the session is saved.
    pub fn snapshot(&self) -> Self {
        let mut saved = self.clone();
        saved.earlier_secs = self.elapsed_secs();
        saved.started = None;
        saved
    }
}

/// `12.3K`, `1.2M`.
pub fn short(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_logs_requests() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("usage.jsonl");
        let mut meter = Meter::default();
        meter.start();
        let usage = ir::Usage {
            input: 12_000,
            output: 300,
            cache_read: 10_000,
            cache_write: 1_000,
            reasoning: 0,
        };
        meter.record("m", &usage, Some(&log));
        meter.record("m", &usage, Some(&log));
        assert_eq!(meter.totals.input, 2_000);
        assert_eq!(meter.totals.prompt(), 24_000);
        assert_eq!(meter.context, 12_300);
        let footer = meter.footer();
        assert!(
            footer.starts_with(
                "[girard] turn 2 | context 12.3K tokens | in 24.0K (cached 20.0K) out 600"
            ),
            "{footer}"
        );
        let lines = std::fs::read_to_string(&log).unwrap();
        assert_eq!(lines.lines().count(), 2);
        assert!(lines.contains(r#""input":1000"#), "{lines}");
    }
}
