//! The live harness suite: Girard's built-in features, exercised through a
//! real workspace on the real harness CLIs and the user's own subscriptions.
//! Every scenario runs once per selected harness and records its outcome, and
//! `harness_live_report` compiles the outcomes into
//! `docs/harness-integration.md`.
//!
//! ```sh
//! GIRARD_LIVE_HARNESSES=claude,codex,copilot \
//!   cargo test -p girard --release harness_live -- --ignored --test-threads=1
//! ```
//!
//! `GIRARD_LIVE_<CLAUDE|CODEX|COPILOT>_MODEL` picks a harness's model (the
//! newest Haiku for Claude Code and the account's default otherwise).
//! `GIRARD_LIVE_ONLY=id,id` runs only those scenarios and
//! `GIRARD_LIVE_SKIP=id,id` leaves them out.
//!
//! `scripts/harness-sim.sh` runs it all without subscriptions, on a
//! scripted model (`fixtures/fake_model.py`).

mod report;
mod rig;
mod scenarios;

use agent_core::HarnessKind;
use std::{panic::AssertUnwindSafe, time::Instant};

/// How a scenario went for one harness.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Outcome {
    Pass,
    /// It works, with a caveat.
    Partial(String),
    Fail(String),
    /// The harness has no such thing, by design.
    NotApplicable(String),
    /// It couldn't run here (not installed, not signed in, no network…).
    Skipped(String),
}

/// What the code suggests a harness will do, for cells not run yet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Expect {
    Pass,
    Partial,
    Fail,
}

/// One feature, checked the same way on every harness.
pub(super) struct Scenario {
    pub id: &'static str,
    pub area: &'static str,
    pub feature: &'static str,
    /// How the feature reaches the harness.
    pub mechanism: &'static str,
    /// Code-analysis predictions that differ from a pass, with the reason.
    pub expected: &'static [(HarnessKind, Expect, &'static str)],
    pub run: fn(HarnessKind) -> Outcome,
}

impl Scenario {
    pub fn expectation(&self, harness: HarnessKind) -> (Expect, &'static str) {
        self.expected
            .iter()
            .find(|(h, ..)| *h == harness)
            .map_or((Expect::Pass, ""), |(_, e, why)| (*e, *why))
    }
}

/// Every scenario, in report order.
pub(super) fn all() -> Vec<&'static Scenario> {
    scenarios::GROUPS.iter().flat_map(|g| g.iter()).collect()
}

/// The harnesses `GIRARD_LIVE_HARNESSES` selects (Claude Code by default).
fn selected() -> Vec<HarnessKind> {
    let names = std::env::var("GIRARD_LIVE_HARNESSES").unwrap_or_else(|_| "claude".into());
    names
        .split(',')
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| match n {
            "claude" => HarnessKind::ClaudeCode,
            "codex" => HarnessKind::Codex,
            "copilot" => HarnessKind::CopilotCli,
            "girard" => HarnessKind::Girard,
            other => panic!("unknown harness {other:?} in GIRARD_LIVE_HARNESSES"),
        })
        .collect()
}

/// Runs `scenarios` on every selected harness, records each outcome, and
/// fails at the end if any failed.
fn run_group(scenarios: &[Scenario]) {
    let only = std::env::var("GIRARD_LIVE_ONLY").ok();
    let skip = std::env::var("GIRARD_LIVE_SKIP").unwrap_or_default();
    let mut failures = Vec::new();
    for harness in selected() {
        for scenario in scenarios {
            if only
                .as_deref()
                .is_some_and(|o| !o.split(',').any(|id| id == scenario.id))
                || skip.split(',').any(|id| id == scenario.id)
            {
                continue;
            }
            let started = Instant::now();
            let mut outcome = attempt(scenario, harness);
            if let Outcome::Fail(first) = &outcome {
                eprintln!("[{}/{harness:?}] retrying after: {first}", scenario.id);
                outcome = match attempt(scenario, harness) {
                    Outcome::Pass => Outcome::Partial(format!("flaky: first attempt: {first}")),
                    // A retry that couldn't run says nothing about the failure.
                    Outcome::Skipped(_) => outcome,
                    other => other,
                };
            }
            eprintln!("[{}/{harness:?}] {outcome:?}", scenario.id);
            report::record(scenario, harness, &outcome, started.elapsed());
            if let Outcome::Fail(why) = &outcome {
                failures.push(format!("{}/{harness:?}: {why}", scenario.id));
            }
        }
    }
    assert!(failures.is_empty(), "failed:\n{}", failures.join("\n"));
}

fn attempt(scenario: &Scenario, harness: HarnessKind) -> Outcome {
    std::panic::catch_unwind(AssertUnwindSafe(|| (scenario.run)(harness))).unwrap_or_else(|p| {
        let message = p
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        Outcome::Fail(format!("panicked: {message}"))
    })
}

#[test]
#[ignore = "drives real harness CLIs on the user's subscriptions"]
fn harness_live_core() {
    run_group(scenarios::core::ALL);
}

#[test]
#[ignore = "drives real harness CLIs on the user's subscriptions"]
fn harness_live_permissions() {
    run_group(scenarios::permissions::ALL);
}

#[test]
#[ignore = "drives real harness CLIs on the user's subscriptions"]
fn harness_live_cards() {
    run_group(scenarios::cards::ALL);
}

#[test]
#[ignore = "drives real harness CLIs on the user's subscriptions"]
fn harness_live_girard_tools() {
    run_group(scenarios::girard_tools::ALL);
}

#[test]
#[ignore = "drives real harness CLIs on the user's subscriptions"]
fn harness_live_mcp() {
    run_group(scenarios::mcp::ALL);
}

#[test]
#[ignore = "drives real harness CLIs on the user's subscriptions"]
fn harness_live_flows() {
    run_group(scenarios::flows::ALL);
}

/// Compiles the recorded outcomes into `docs/harness-integration.md`.
#[test]
#[ignore = "rewrites docs/harness-integration.md from target/harness-live"]
fn harness_live_report() {
    report::write_doc();
}
