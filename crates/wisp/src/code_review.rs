//! The agent that reviews tickets in the Kanban Code Review stage.

use agent_core::HarnessKind;
use anyhow::Result;
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::{agents::AgentConfig, store::AgentSetup};

const FILE: &str = "code_review.json";
/// The name of the agent made from a reviewer set before reviewers were agents.
const MIGRATED_NAME: &str = "Code Reviewer";

/// Kept in its own file, like the notification settings, so stale workspace
/// saves can't undo a change made in the settings dialog.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodeReviewPrefs {
    /// The id of the reviewing agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The harness and model chosen before reviewers were agents; read once
    /// to make an agent of it.
    #[serde(skip_serializing)]
    pub reviewer: Option<LegacyReviewer>,
}
impl Global for CodeReviewPrefs {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyReviewer {
    pub harness: HarnessKind,
    pub provider: String,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
}

impl LegacyReviewer {
    /// The agent that reviews as this reviewer did.
    fn config(&self, name: &str) -> AgentConfig {
        AgentConfig {
            name: name.into(),
            harness: self.harness,
            provider: self.provider.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            wisp_tools: None,
            mcp_servers: None,
            skills: None,
            container: None,
        }
    }

    fn matches(&self, config: &AgentConfig) -> bool {
        config.harness == self.harness
            && config.provider == self.provider
            && config.model == self.model
            && config.effort == self.effort
    }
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

/// Makes an agent of a reviewer chosen before reviewers were agents, or picks
/// an agent that already reviews the same way; returns its id.
fn migrate(legacy: &LegacyReviewer) -> Result<String> {
    let agents = crate::agents::load();
    if let Some(agent) = agents
        .iter()
        .find(|a| a.config.as_ref().is_ok_and(|c| legacy.matches(c)))
    {
        return Ok(agent.id.clone());
    }
    let taken = |name: &str| {
        agents
            .iter()
            .any(|a| a.name().to_lowercase() == name.to_lowercase())
    };
    let name = (1..)
        .map(|n| match n {
            1 => MIGRATED_NAME.to_string(),
            n => format!("{MIGRATED_NAME} {n}"),
        })
        .find(|name| !taken(name))
        .unwrap_or_else(|| MIGRATED_NAME.into());
    crate::agents::create(legacy.config(&name), None)
}

pub fn init(cx: &mut App) {
    let path = crate::store::data_dir().join(FILE);
    let mut prefs: CodeReviewPrefs = crate::store::read_json(&path).unwrap_or_default();
    if prefs.agent.is_none()
        && let Some(legacy) = prefs.reviewer.take()
    {
        match crate::agents::change(cx, || migrate(&legacy)) {
            Ok(id) => {
                prefs.agent = Some(id);
                if let Err(e) = crate::store::write_json(&path, &prefs) {
                    tracing::warn!("Cannot save the code review agent: {e:#}");
                }
            }
            Err(e) => tracing::warn!("Cannot make an agent of the code reviewer: {e:#}"),
        }
    }
    cx.set_global(prefs);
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
    let value = CodeReviewPrefs {
        agent,
        reviewer: None,
    };
    crate::store::save_setting(FILE, &value, "the code review settings", window, cx);
    cx.set_global(value);
}

#[cfg(test)]
mod tests {
    use super::{CodeReviewPrefs, HarnessKind, LegacyReviewer, Reviewer, migrate};

    fn legacy() -> LegacyReviewer {
        LegacyReviewer {
            harness: HarnessKind::Codex,
            provider: "chatgpt".into(),
            model: "gpt-5".into(),
            effort: Some("high".into()),
        }
    }

    #[test]
    fn reviewer_runs_as_its_agent() {
        let reviewer = Reviewer {
            agent: "reviewer".into(),
            config: legacy().config("Reviewer"),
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

    #[test]
    fn legacy_reviewer_becomes_an_agent() {
        let tmp = tempfile::tempdir().unwrap();
        let _dir = crate::store::TestDataDir::new(tmp.path().into());
        let prefs: CodeReviewPrefs = serde_json::from_str(
            r#"{ "reviewer": { "harness": "codex", "provider": "chatgpt", "model": "gpt-5", "effort": "high" } }"#,
        )
        .unwrap();
        assert_eq!(prefs.reviewer, Some(legacy()));

        // Another agent already holds the name.
        let mut other = legacy().config("Code Reviewer");
        other.model = "gpt-5-mini".into();
        crate::agents::create(other, None).unwrap();
        let id = migrate(&legacy()).unwrap();
        assert_eq!(id, "code-reviewer-2");
        let agents = crate::agents::load();
        let agent = agents.iter().find(|a| a.id == id).unwrap();
        assert_eq!(
            agent.config.as_ref().unwrap(),
            &legacy().config("Code Reviewer 2")
        );
        // A second migration finds the same agent instead of adding one.
        assert_eq!(migrate(&legacy()).unwrap(), id);
        assert_eq!(crate::agents::load().len(), 2);

        // Only the agent is saved; the old reviewer is dropped.
        let saved = CodeReviewPrefs {
            agent: Some(id),
            reviewer: Some(legacy()),
        };
        assert_eq!(
            serde_json::to_string(&saved).unwrap(),
            r#"{"agent":"code-reviewer-2"}"#
        );
    }
}
