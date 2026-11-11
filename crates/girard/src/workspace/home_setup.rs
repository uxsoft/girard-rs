//! Sets Home up: the Work IQ MCP server, the Home brief agent and the
//! automation that runs it, then signs in to Work IQ and runs it once.

use chrono::Utc;

use super::*;
use crate::{
    agents::{self, AgentConfig},
    automations::Automation,
    home,
    mcp::{McpDraft, McpKind},
    mcp_oauth::PresetClient,
};

/// Where setting Home up stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum HomeSetup {
    #[default]
    Idle,
    /// Doing the step it names.
    Working(&'static str),
    /// The tenant's admin hasn't approved Work IQ yet.
    NeedsConsent(String),
    Failed(String),
}

/// Whether a sign-in error is Entra asking for admin approval.
fn needs_consent(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "aadsts65001",
        "aadsts90094",
        "aadsts90008",
        "admin approval",
        "consent",
    ]
    .iter()
    .any(|needle| error.contains(needle))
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

    pub(super) fn workiq_signed_in(&self, cx: &App) -> bool {
        self.mcp.read(cx).signed_in(home::WORKIQ_ID)
    }

    pub(super) fn workiq_trusted(&self, cx: &App) -> bool {
        self.mcp
            .read(cx)
            .server(home::WORKIQ_ID)
            .is_some_and(|s| s.trusted)
    }

    /// Lets the brief's runs use Work IQ without asking for each tool.
    pub(super) fn trust_workiq(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = self
            .mcp
            .update(cx, |m, cx| m.set_trusted(home::WORKIQ_ID, true, cx))
        {
            window.push_notification(format!("Couldn't trust Work IQ: {e:#}"), cx);
        }
    }

    /// Creates whatever of Home's server, agent and automation is missing,
    /// signs in to Work IQ when needed and runs the brief.
    pub(super) fn set_up_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.home_setup, HomeSetup::Working(_)) {
            return;
        }
        if let Err(error) = self.ensure_home_automation(window, cx) {
            self.home_setup = HomeSetup::Failed(error);
            cx.notify();
            return;
        }
        let save = match self.mcp.read(cx).server(home::WORKIQ_ID) {
            Some(_) => None,
            None => Some(self.mcp.update(cx, |m, cx| {
                m.save(
                    Some(home::WORKIQ_ID.into()),
                    McpDraft {
                        name: "Work IQ".into(),
                        kind: McpKind::Http,
                        command: String::new(),
                        args: Vec::new(),
                        url: home::WORKIQ_URL.into(),
                        values: Vec::new(),
                        oauth: true,
                        oauth_client_name: None,
                        oauth_client: Some(PresetClient {
                            client_id: home::WORKIQ_CLIENT_ID.into(),
                            redirect_port: Some(home::WORKIQ_REDIRECT_PORT),
                        }),
                    },
                    cx,
                )
            })),
        };
        self.home_setup = HomeSetup::Working("Adding Work IQ…");
        cx.notify();
        self._home_setup_task = Some(cx.spawn(async move |this, cx| {
            if let Some(save) = save
                && let Err(e) = save.await
            {
                this.update(cx, |this, cx| {
                    this.home_setup = HomeSetup::Failed(format!("Couldn't add Work IQ: {e:#}"));
                    cx.notify();
                })
                .ok();
                return;
            }
            let sign_in = this
                .update(cx, |this, cx| {
                    if this.workiq_signed_in(cx) {
                        return None;
                    }
                    this.home_setup =
                        HomeSetup::Working("Sign in to Microsoft 365 in your browser…");
                    cx.notify();
                    Some(this.mcp.update(cx, |m, cx| m.sign_in(home::WORKIQ_ID, cx)))
                })
                .ok()
                .flatten();
            let signed = match sign_in {
                Some(task) => task.await,
                None => Ok(()),
            };
            this.update(cx, |this, cx| {
                this.home_setup = match signed {
                    Ok(()) => {
                        this.refresh_home(cx);
                        HomeSetup::Idle
                    }
                    Err(e) => {
                        let error = format!("{e:#}");
                        if needs_consent(&error) {
                            HomeSetup::NeedsConsent(error)
                        } else {
                            HomeSetup::Failed(format!("Signing in to Work IQ didn't work: {error}"))
                        }
                    }
                };
                cx.notify();
            })
            .ok();
        }));
    }

    /// The Home brief agent's id, creating the agent when it's missing.
    fn ensure_home_agent(&self, cx: &mut Context<Self>) -> Result<String, String> {
        if let Some(agent) = agents::load()
            .into_iter()
            .find(|a| a.id == home::AGENT_SLUG)
        {
            return Ok(agent.id);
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
        let config = AgentConfig {
            name: "Home brief".into(),
            harness,
            provider: choice.provider_id,
            model: choice.model.id,
            effort: Some("medium".into()),
            girard_tools: Some(["publish_home_brief".to_string()].into()),
            mcp_servers: Some([home::WORKIQ_ID.to_string()].into()),
            skills: Some(Default::default()),
            sandbox: None,
        };
        let id = agents::create(config, None).map_err(|e| format!("{e:#}"))?;
        agents::hub(cx).update(cx, |h, cx| h.reload(cx));
        Ok(id)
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
        let agent_id = self.ensure_home_agent(cx)?;
        let agent = agents::load()
            .into_iter()
            .find(|a| a.id == agent_id)
            .and_then(|a| a.config.ok())
            .ok_or("The Home brief agent can't be read.")?;
        let id = uuid::Uuid::new_v4().to_string();
        let (cwd, _) = self.automation_location(&id, None)?;
        let name = "Home brief".to_string();
        let folder = ProjectRecord::new(name.clone(), cwd);
        let mut record = SessionRecord::new(&folder, self.defaults(cx));
        agents::apply(&agent_id, &agent, &mut record.setup);
        record.automation_id = Some(id.clone());
        record.title = name.clone();
        let now = Utc::now();
        let mut automation = Automation {
            id: id.clone(),
            name,
            schedule: home::SCHEDULE.into(),
            instructions: home::INSTRUCTIONS.into(),
            project_id: None,
            session_id: record.id.clone(),
            enabled: true,
            created_at: now,
            last_run_at: None,
            next_run_at: None,
        };
        automation.reschedule(now);
        store::save_session(&record).map_err(|e| format!("Cannot save the chat: {e:#}"))?;
        if let Err(e) = self.automations.update(cx, |a, cx| a.add(automation, cx)) {
            store::delete_session(&record.id).ok();
            return Err(format!("Cannot save the automation: {e:#}"));
        }
        let session = cx.new(|cx| Session::new(record, cx));
        self._subscriptions
            .extend(Self::watch_session(&session, window, cx));
        self.sessions.insert(0, session);
        self.settings.home.automation_id = Some(id);
        self.save_settings();
        Ok(())
    }

    /// Runs the brief now, unless a run is going.
    pub(super) fn refresh_home(&mut self, cx: &mut Context<Self>) {
        let Some(automation) = self.home_automation(cx) else {
            return;
        };
        let Some(session) = self.automation_session(&automation.id, cx) else {
            return;
        };
        if Self::automation_busy(&session, cx) {
            return;
        }
        let now = Utc::now();
        match self.start_automation_run(&session, &automation, None, now, cx) {
            Ok(()) => {
                let mut ran = automation;
                ran.last_run_at = Some(now);
                self.automations.update(cx, |a, cx| a.update(ran, cx)).ok();
            }
            Err(error) => {
                self.home_setup = HomeSetup::Failed(format!("Couldn't run the brief: {error}"))
            }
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
    fn tells_admin_consent_from_other_sign_in_errors() {
        assert!(super::needs_consent(
            "Signing in didn't work: consent_required: AADSTS65001: The user or administrator has not consented"
        ));
        assert!(super::needs_consent("AADSTS90094: Need admin approval"));
        assert!(!super::needs_consent(
            "Nobody finished signing in within 10 minutes"
        ));
    }
}
