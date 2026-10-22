//! The harness and model that review tickets in the Kanban Code Review stage.

use agent_core::HarnessKind;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store::AgentSetup;

const FILE: &str = "code_review.json";

/// Kept in its own file, like the notification settings, so stale workspace
/// saves can't undo a change made in the settings dialog.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeReviewPrefs {
    pub reviewer: Option<Reviewer>,
}
impl Global for CodeReviewPrefs {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reviewer {
    pub harness: HarnessKind,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
}

impl Reviewer {
    /// The reviewer's session setup: read-only, in the harness's plan mode.
    pub fn setup(&self) -> AgentSetup {
        let harness = crate::harnesses::get(self.harness);
        AgentSetup {
            agent: None,
            harness: self.harness,
            provider: self.provider.clone(),
            model: Some(self.model.clone()),
            effort: self.effort.clone(),
            mode: harness
                .plan_mode()
                .unwrap_or_else(|| harness.default_mode()),
        }
    }

    /// Whether it would review with the ticket's own harness and model.
    pub fn same_as(&self, setup: &AgentSetup) -> bool {
        self.harness == setup.harness && setup.model.as_deref() == Some(self.model.as_str())
    }
}

pub fn init(cx: &mut App) {
    let saved = crate::store::read_json(&crate::store::data_dir().join(FILE)).unwrap_or_default();
    cx.set_global::<CodeReviewPrefs>(saved);
}

pub fn reviewer(cx: &App) -> Option<Reviewer> {
    cx.try_global::<CodeReviewPrefs>()
        .and_then(|prefs| prefs.reviewer.clone())
}

pub fn set(reviewer: Option<Reviewer>, window: &mut Window, cx: &mut App) {
    let value = CodeReviewPrefs { reviewer };
    crate::store::save_setting(FILE, &value, "the code review settings", window, cx);
    cx.set_global(value);
}

#[cfg(test)]
mod tests {
    use super::{AgentSetup, HarnessKind, Reviewer};

    #[test]
    fn reviewer_must_differ_in_harness_or_model() {
        let reviewer = Reviewer {
            harness: HarnessKind::Codex,
            provider: "chatgpt".into(),
            model: "gpt-5".into(),
            effort: None,
        };
        let mut setup = AgentSetup {
            agent: None,
            harness: HarnessKind::Codex,
            provider: "chatgpt".into(),
            model: Some("gpt-5".into()),
            effort: None,
            mode: String::new(),
        };
        assert!(reviewer.same_as(&setup));
        setup.model = Some("gpt-5-mini".into());
        assert!(!reviewer.same_as(&setup));
        setup.model = Some("gpt-5".into());
        setup.harness = HarnessKind::CopilotCli;
        assert!(!reviewer.same_as(&setup));
    }
}
