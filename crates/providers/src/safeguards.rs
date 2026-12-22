//! Which models a provider recently refused Claude Code's `safeguards` for.

use agent_core::Locked as _;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// How long a model a provider refused `safeguards` for goes without them.
/// Which models a provider takes them on depends on its rollout, so a
/// refusal doesn't last.
pub(crate) const SAFEGUARD_REFUSAL_TTL: Duration = Duration::from_secs(60 * 60);

/// The models a provider recently refused `safeguards` for. Until a refusal
/// runs out the gateway leaves the field off, and sessions on the model get
/// Girard's auto mode reviewer (see [`crate::auto_by_girard`]): a running one
/// restarts for it before its next message.
#[derive(Default)]
pub(crate) struct SafeguardRefusals(Mutex<HashMap<String, Instant>>);

impl SafeguardRefusals {
    pub(crate) fn record(&self, model: &str, now: Instant) {
        self.0.locked().insert(model.to_string(), now);
    }

    pub(crate) fn active(&self, model: &str, now: Instant) -> bool {
        let mut refusals = self.0.locked();
        let Some(at) = refusals.get(model) else {
            return false;
        };
        let active = now.saturating_duration_since(*at) < SAFEGUARD_REFUSAL_TTL;
        if !active {
            tracing::info!("asking again for safeguards on {model}");
            refusals.remove(model);
        }
        active
    }
}
