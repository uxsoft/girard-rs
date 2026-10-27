//! The agent that reviews tickets in the Kanban Code Review stage.

use agent_core::HarnessKind;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{
    agents::AgentConfig,
    store::{AgentSetup, SettingFile},
};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeReviewPrefs {
    /// The id of the reviewing agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}
impl Global for CodeReviewPrefs {}

impl SettingFile for CodeReviewPrefs {
    const FILE: &'static str = "code_review.json";
    const WHAT: &'static str = "the code review settings";
}

/// The reviewing agent, resolved from its id.
#[derive(Clone, Debug, PartialEq)]
pub struct Reviewer {
    pub agent: String,
    pub config: AgentConfig,
}

impl Reviewer {
    pub fn harness(&self) -> HarnessKind {
        self.config.harness
    }

    /// The reviewer's session setup: the agent's, read-only in the harness's
    /// plan mode.
    pub fn setup(&self) -> AgentSetup {
        let harness = crate::harnesses::get(self.config.harness);
        AgentSetup {
            agent: Some(self.agent.clone()),
            harness: self.config.harness,
            provider: self.config.provider.clone(),
            model: Some(self.config.model.clone()),
            effort: self.config.effort.clone(),
            mode: harness
                .plan_mode()
                .unwrap_or_else(|| harness.default_mode()),
        }
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(CodeReviewPrefs::load());
}

/// The id of the reviewing agent, which may no longer exist.
pub fn agent_id(cx: &App) -> Option<String> {
    cx.try_global::<CodeReviewPrefs>()
        .and_then(|prefs| prefs.agent.clone())
}

/// The reviewing agent, or why there is none to review with.
pub fn reviewer(cx: &App) -> Result<Reviewer, &'static str> {
    let agent = agent_id(cx).ok_or("Choose a code review agent in Settings → Agents")?;
    let config = crate::agents::try_hub(cx)
        .and_then(|hub| hub.read(cx).config(&agent).cloned())
        .ok_or("The code review agent no longer exists; pick another in Settings → Agents")?;
    Ok(Reviewer { agent, config })
}

pub fn set(agent: Option<String>, window: &mut Window, cx: &mut App) {
    CodeReviewPrefs { agent }.save(window, cx);
}

#[cfg(test)]
mod tests {
    use super::{AgentConfig, HarnessKind, Reviewer};

    #[test]
    fn reviewer_runs_as_its_agent() {
        let reviewer = Reviewer {
            agent: "reviewer".into(),
            config: AgentConfig {
                name: "Reviewer".into(),
                harness: HarnessKind::Codex,
                provider: "chatgpt".into(),
                model: "gpt-5".into(),
                effort: Some("high".into()),
                girard_tools: None,
                mcp_servers: None,
                skills: None,
                sandbox: None,
            },
        };
        let setup = reviewer.setup();
        assert_eq!(setup.agent.as_deref(), Some("reviewer"));
        assert_eq!(
            (
                setup.harness,
                setup.provider.as_str(),
                setup.model.as_deref()
            ),
            (HarnessKind::Codex, "chatgpt", Some("gpt-5"))
        );
        assert_eq!(setup.effort.as_deref(), Some("high"));
    }
}
