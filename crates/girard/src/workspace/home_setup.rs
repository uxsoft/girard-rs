//! Sets Home up: the Home brief agent and the automation that runs it,
//! reading Microsoft 365 through Girard's Microsoft 365 tools; sends the
//! user to Settings › Microsoft 365 when those aren't connected yet, and
//! runs the brief once they are. Also moves a Home set up with Microsoft's
//! Work IQ server over to the built-in tools.

use std::collections::BTreeSet;

use super::automations::RunNow;
use super::*;
use crate::{
    agents::{self, AgentConfig},
    automation_dialog::AutomationForm,
    automations::Automation,
    home,
};

/// Where setting Home up stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum HomeSetup {
    #[default]
    Idle,
    /// Microsoft 365 isn't connected; Settings › Microsoft 365 is open.
    NeedsMicrosoft365,
    Failed(String),
}

/// The Girard tools the Home brief agent gets.
fn brief_tools() -> BTreeSet<String> {
    std::iter::once("publish_home_brief")
        .chain(home::BRIEF_TOOLS)
        .map(str::to_owned)
        .collect()
}

impl Workspace {
    /// The automation that writes Home's brief, once Home is set up.
    pub(super) fn home_automation(&self, cx: &App) -> Option<Automation> {
        let id = self.settings.home.automation_id.as_deref()?;
        self.automations.read(cx).get(id).cloned()
    }

    /// Whether the brief's automation is running now.
    pub(super) fn home_running(&self, cx: &App) -> bool {
        self.settings
            .home
            .automation_id
            .as_deref()
            .and_then(|id| self.automation_session(id, cx))
            .is_some_and(|s| Self::automation_busy(&s, cx))
    }

    /// Whether the Microsoft 365 tools can read mail and calendar: both
    /// areas are on, and the app is approved for reading them.
    pub(super) fn microsoft_365_connected(&self) -> bool {
        use crate::graph::{api, client};
        let areas = client::connected_areas();
        ["list_mail", "list_events"].into_iter().all(|name| {
            api::spec(name)
                .is_some_and(|spec| areas.contains(&spec.area) && client::allows(spec.needs))
        })
    }

    /// Opens Settings at Microsoft 365.
    pub(super) fn open_microsoft_365_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::settings_dialog::nav::open_at(crate::settings_dialog::nav::MICROSOFT_365, cx);
        self.open_settings(window, cx);
    }

    /// Creates whatever of Home's agent and automation is missing, then
    /// runs the brief, or opens Settings › Microsoft 365 when it can't read
    /// Microsoft 365 yet.
    pub(super) fn set_up_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.ensure_home_automation(window, cx) {
            self.home_setup = HomeSetup::Failed(error);
            cx.notify();
            return;
        }
        if !self.microsoft_365_connected() {
            self.home_setup = HomeSetup::NeedsMicrosoft365;
            self.open_microsoft_365_settings(window, cx);
            cx.notify();
            return;
        }
        self.home_setup = match self.refresh_home(cx) {
            Ok(()) => HomeSetup::Idle,
            Err(error) => HomeSetup::Failed(error),
        };
        cx.notify();
    }

    /// Runs the brief once Microsoft 365 connects while Home waits for it.
    pub(super) fn microsoft_365_changed(&mut self, cx: &mut Context<Self>) {
        if self.home_setup == HomeSetup::NeedsMicrosoft365 && self.microsoft_365_connected() {
            self.home_setup = match self.refresh_home(cx) {
                Ok(()) => HomeSetup::Idle,
                Err(error) => HomeSetup::Failed(error),
            };
        }
        cx.notify();
    }

    /// Moves a Home brief set up with Work IQ to the Microsoft 365 tools:
    /// its agent gets them instead of the Work IQ server, and its
    /// automation the new instructions. The Work IQ server itself is the
    /// user's, and stays.
    pub(super) fn migrate_home_brief(&mut self, cx: &mut Context<Self>) {
        // Once: it reads agent files, and every launch runs this.
        if self.settings.home.graph_migrated {
            return;
        }
        self.settings.home.graph_migrated = true;
        self.save_settings();
        if let Some(id) = self.settings.home.agent_id.clone()
            && let Some(agent) = agents::load().into_iter().find(|a| a.id == id)
            && let Ok(mut config) = agent.config
            && config
                .mcp_servers
                .as_ref()
                .is_some_and(|s| s.contains(home::LEGACY_WORKIQ_ID))
        {
            config.girard_tools = Some(brief_tools());
            config.mcp_servers = Some(BTreeSet::new());
            match agents::update(&id, config, agents::IconChange::Keep) {
                Ok(()) => agents::hub(cx).update(cx, |h, cx| h.reload(cx)),
                Err(err) => {
                    tracing::warn!("couldn't move the Home brief agent off Work IQ: {err:#}")
                }
            }
        }
        if let Some(mut automation) = self.home_automation(cx)
            && automation
                .instructions
                .contains("using the Work IQ MCP server")
        {
            automation.instructions = home::INSTRUCTIONS.into();
            if let Err(err) = self
                .automations
                .update(cx, |a, cx| a.update(automation, cx))
            {
                tracing::warn!("couldn't update the Home brief's instructions: {err:#}");
            }
        }
    }

    /// The Home brief agent, by the id Home keeps; creates it when it's
    /// missing or can't be read. An agent of the user's that happens to be
    /// called "Home brief" is never taken for it.
    fn ensure_home_agent(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<(String, AgentConfig), String> {
        let kept = self.settings.home.agent_id.as_deref().and_then(|id| {
            agents::load()
                .into_iter()
                .find(|a| a.id == id)
                .and_then(|a| Some((a.id, a.config.ok()?)))
        });
        if let Some(agent) = kept {
            return Ok(agent);
        }
        let harness = HarnessKind::ClaudeCode;
        let choice = self
            .hub
            .read(cx)
            .default_choice(
                harness,
                self.settings.last_provider.as_deref(),
                self.settings.last_model.as_deref(),
            )
            .ok_or("Connect a provider for Claude Code in Settings first.")?;
        let config = |name: String| AgentConfig {
            name,
            harness,
            provider: choice.provider_id.clone(),
            model: choice.model.id.clone(),
            effort: Some("medium".into()),
            girard_tools: Some(brief_tools()),
            mcp_servers: Some(BTreeSet::new()),
            skills: Some(Default::default()),
            sandbox: None,
        };
        let names = std::iter::once("Home brief".to_string())
            .chain((2..=9).map(|n| format!("Home brief {n}")));
        let taken = |name: &str| {
            agents::load()
                .iter()
                .any(|a| a.name().to_lowercase() == name.to_lowercase())
        };
        let name = names
            .into_iter()
            .find(|name| !taken(name))
            .ok_or("Rename one of your \"Home brief\" agents first.")?;
        let config = config(name);
        let id = agents::create(config.clone(), None).map_err(|e| format!("{e:#}"))?;
        agents::hub(cx).update(cx, |h, cx| h.reload(cx));
        self.settings.home.agent_id = Some(id.clone());
        self.save_settings();
        Ok((id, config))
    }

    /// Creates the brief's automation and its chat when there is none.
    fn ensure_home_automation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.home_automation(cx).is_some() {
            return Ok(());
        }
        let (agent_id, agent) = self.ensure_home_agent(cx)?;
        let form = AutomationForm {
            name: "Home brief".into(),
            schedule: home::SCHEDULE.into(),
            instructions: home::INSTRUCTIONS.into(),
            project_id: None,
            enabled: true,
        };
        let (id, _) = self.add_automation(form, Some((&agent_id, &agent)), window, cx)?;
        self.settings.home.automation_id = Some(id);
        self.save_settings();
        Ok(())
    }

    /// Runs the brief now; a run already going counts as done.
    pub(super) fn refresh_home(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(id) = self.settings.home.automation_id.clone() else {
            return Ok(());
        };
        let result = match self.start_run_now(&id, cx) {
            Ok(_) | Err(RunNow::Busy(_)) => Ok(()),
            Err(RunNow::Missing) => {
                Err("The Home brief automation was deleted. Set Home up again.".into())
            }
            Err(RunNow::NotLoaded) => Err("The Home brief's chat isn't loaded.".into()),
            Err(RunNow::Failed(error)) => Err(format!("Couldn't run the brief: {error}")),
        };
        cx.notify();
        result
    }

    /// Refresh, from Home's button: shows why a run couldn't start, and
    /// clears an earlier failure once one does.
    pub(super) fn refresh_home_now(&mut self, cx: &mut Context<Self>) {
        match self.refresh_home(cx) {
            Ok(()) => {
                if matches!(self.home_setup, HomeSetup::Failed(_)) {
                    self.home_setup = HomeSetup::Idle;
                }
            }
            Err(error) => self.home_setup = HomeSetup::Failed(error),
        }
        cx.notify();
    }

    /// Opens the brief's chat, to see its runs.
    pub(super) fn open_home_runs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self
            .settings
            .home
            .automation_id
            .clone()
            .and_then(|id| self.automation_session(&id, cx));
        if let Some(session) = session {
            self.activate(session, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_brief_only_reads() {
        let tools = super::brief_tools();
        assert!(tools.contains("publish_home_brief"));
        for tool in crate::home::BRIEF_TOOLS {
            let spec = crate::graph::api::spec(tool).expect(tool);
            assert!(!spec.write, "{tool} writes");
        }
    }
}
