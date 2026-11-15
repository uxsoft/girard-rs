//! Runs automations once they fall due, and creates, edits and deletes them.

use chrono::{DateTime, Utc};

use super::*;
use crate::{
    automation_dialog::{AutomationDialog, AutomationDialogEvent, AutomationForm},
    automations::{self, Automation},
    local_server::Sender,
    wakeups,
};

/// Failed starts of a run before it is given up until the next scheduled time.
const GIVE_UP_AFTER_ATTEMPTS: u32 = 3;

/// Why an automation can't run now.
pub(super) enum RunNow {
    /// It no longer exists.
    Missing,
    /// Its chat isn't loaded.
    NotLoaded,
    /// A run, named by the automation, is still going.
    Busy(String),
    Failed(String),
}

/// Failed starts of an automation's due run so far.
#[derive(Default)]
pub(super) struct AutomationRetry {
    attempts: u32,
    next_try: Option<DateTime<Utc>>,
}

impl Workspace {
    pub(super) fn automation_session(&self, id: &str, cx: &App) -> Option<Entity<Session>> {
        let automation = self.automations.read(cx).get(id)?;
        self.session_by_id(&automation.session_id, cx)
    }

    /// Whether `session` is still busy with a run or waits for the user, so
    /// another run can't start.
    pub(super) fn automation_busy(session: &Entity<Session>, cx: &App) -> bool {
        let s = session.read(cx);
        s.is_working() || s.status() == Status::NeedsInput || !s.queue.is_empty()
    }

    /// Starts a run of `automation` in a fresh harness conversation.
    fn start_automation_run(
        &self,
        session: &Entity<Session>,
        automation: &Automation,
        scheduled_for: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let spawn = self.spawn_context(session, cx)?;
        session.update(cx, |s, cx| {
            if s.has_process() {
                s.stop(cx);
            }
            s.record.harness_session_id = None;
        });
        let body = automations::run_body(automation, scheduled_for, now);
        let message = peers::peer_message(
            Sender::Automation {
                name: &automation.name,
            },
            &body,
        );
        session
            .update(cx, |s, cx| s.deliver(message, Some(&spawn), cx))
            .map(|_| ())
    }

    /// Notes a run (or a skipped one) and schedules the next.
    fn advance_automation(
        &mut self,
        id: &str,
        ran_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) {
        self.automation_retries.remove(id);
        let Some(mut automation) = self.automations.read(cx).get(id).cloned() else {
            return;
        };
        if ran_at.is_some() {
            automation.last_run_at = ran_at;
        }
        automation.reschedule(now);
        if let Err(err) = self
            .automations
            .update(cx, |a, cx| a.update(automation, cx))
        {
            tracing::warn!("saving automation {id}: {err:#}");
        }
    }

    /// Starts the automations due at `now`. A run whose previous one is still
    /// going is skipped; one that can't start is retried a few times.
    pub(super) fn fire_due_automations(
        &mut self,
        now: DateTime<Utc>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let due = automations::due(self.automations.read(cx).all(), now, |id| {
            self.automation_retries.get(id).and_then(|r| r.next_try)
        });
        for automation in due {
            let Some(session) = self.session_by_id(&automation.session_id, cx) else {
                continue;
            };
            let scheduled = automation.next_run_at.unwrap_or(now);
            if Self::automation_busy(&session, cx) {
                session.update(cx, |s, cx| {
                    s.info(
                        format!(
                            "Skipped the run scheduled for {}: the previous run was still going",
                            wakeups::format_local(scheduled)
                        ),
                        cx,
                    )
                });
                self.advance_automation(&automation.id, None, now, cx);
                continue;
            }
            match self.start_automation_run(&session, &automation, Some(scheduled), now, cx) {
                Ok(()) => self.advance_automation(&automation.id, Some(now), now, cx),
                Err(error) => {
                    tracing::warn!("starting automation {}: {error}", automation.name);
                    let retry = self
                        .automation_retries
                        .entry(automation.id.clone())
                        .or_default();
                    retry.attempts += 1;
                    retry.next_try = Some(now + wakeups::retry_delay(retry.attempts));
                    if retry.attempts >= GIVE_UP_AFTER_ATTEMPTS {
                        let message = format!(
                            "Couldn't start the run of \"{}\" scheduled for {}: {error}",
                            automation.name,
                            wakeups::format_local(scheduled)
                        );
                        session.update(cx, |s, cx| s.info(message.clone(), cx));
                        window.push_notification(message, cx);
                        self.advance_automation(&automation.id, None, now, cx);
                    }
                }
            }
        }
    }

    /// Runs automation `id` now, outside its schedule.
    pub(super) fn run_automation_now(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.start_run_now(id, cx) {
            Ok(session) => self.activate(session, window, cx),
            Err(RunNow::Missing) => {}
            Err(RunNow::NotLoaded) => {
                window.push_notification("This automation's chat isn't loaded.", cx)
            }
            Err(RunNow::Busy(name)) => window.push_notification(
                format!("\"{name}\" is still running. Wait for it to finish."),
                cx,
            ),
            Err(RunNow::Failed(error)) => {
                window.push_notification(format!("Couldn't run it: {error}"), cx)
            }
        }
    }

    /// Starts a run of automation `id` outside its schedule and notes it;
    /// returns its chat.
    pub(super) fn start_run_now(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Result<Entity<Session>, RunNow> {
        let automation = self
            .automations
            .read(cx)
            .get(id)
            .cloned()
            .ok_or(RunNow::Missing)?;
        let session = self.automation_session(id, cx).ok_or(RunNow::NotLoaded)?;
        if Self::automation_busy(&session, cx) {
            return Err(RunNow::Busy(automation.name));
        }
        let now = Utc::now();
        self.start_automation_run(&session, &automation, None, now, cx)
            .map_err(RunNow::Failed)?;
        let mut ran = automation;
        ran.last_run_at = Some(now);
        self.automations.update(cx, |a, cx| a.update(ran, cx)).ok();
        Ok(session)
    }

    /// Pauses or resumes automation `id`, keeping its schedule.
    pub(super) fn set_automation_enabled(
        &mut self,
        id: &str,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut automation) = self.automations.read(cx).get(id).cloned() else {
            return;
        };
        automation.enabled = enabled;
        automation.reschedule(Utc::now());
        self.automation_retries.remove(id);
        if let Err(error) = self
            .automations
            .update(cx, |a, cx| a.update(automation, cx))
        {
            window.push_notification(format!("Cannot save the automation: {error:#}"), cx);
        }
        cx.notify();
    }

    /// Opens the form for a new automation, or for editing `id`.
    pub(super) fn open_automation_dialog(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let form = match &id {
            Some(id) => match self.automations.read(cx).get(id) {
                Some(automation) => AutomationForm::of(automation),
                None => {
                    window.push_notification("This automation no longer exists.", cx);
                    return;
                }
            },
            None => AutomationForm {
                schedule: "0 9 * * *".into(),
                enabled: true,
                ..Default::default()
            },
        };
        let mut projects: Vec<(String, String)> = self
            .projects
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        projects.sort_by_cached_key(|(_, name)| name.to_lowercase());
        let editing = id.is_some();
        let view = cx.new(|cx| AutomationDialog::new(form, editing, projects, window, cx));
        self._subscriptions.push(cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &AutomationDialogEvent, window, cx| match event {
                AutomationDialogEvent::Saved(form) => {
                    let result = match &id {
                        Some(id) => this.save_automation(id, form.clone(), cx),
                        None => this.create_automation(form.clone(), window, cx),
                    };
                    match result {
                        Ok(()) => window.close_dialog(cx),
                        Err(error) => window.push_notification(error, cx),
                    }
                }
                AutomationDialogEvent::RunNow => {
                    if let Some(id) = &id {
                        window.close_dialog(cx);
                        this.run_automation_now(id, window, cx);
                    }
                }
                AutomationDialogEvent::Delete => {
                    if let Some(id) = &id {
                        this.delete_automation(id.clone(), window, cx);
                    }
                }
            },
        ));
        AutomationDialog::open(
            view,
            if editing {
                "Automation settings"
            } else {
                "New automation"
            },
            window,
            cx,
        );
    }

    /// Where an automation runs: its project's folder, or one of its own.
    fn automation_location(
        &self,
        id: &str,
        project_id: Option<&str>,
    ) -> Result<(PathBuf, Option<String>), String> {
        if let Some(project) = project_id.and_then(|p| self.project(p)) {
            return Ok((project.path.clone(), Some(project.id.clone())));
        }
        let folder = automations::folder(id);
        std::fs::create_dir_all(&folder)
            .map_err(|e| format!("Cannot create the automation's folder: {e}"))?;
        Ok((folder, None))
    }

    pub(super) fn create_automation(
        &mut self,
        form: AutomationForm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let (_, session) = self.add_automation(form, None, window, cx)?;
        self.activate(session, window, cx);
        Ok(())
    }

    /// Saves a new automation and its chat, which runs as `agent` (its id
    /// and config) when given; returns the automation's id and its chat.
    pub(super) fn add_automation(
        &mut self,
        form: AutomationForm,
        agent: Option<(&str, &crate::agents::AgentConfig)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(String, Entity<Session>), String> {
        let id = uuid::Uuid::new_v4().to_string();
        let (cwd, project_id) = self.automation_location(&id, form.project_id.as_deref())?;
        let folder = ProjectRecord::new(form.name.clone(), cwd);
        let mut record = SessionRecord::new(&folder, self.defaults(cx));
        if let Some((agent_id, config)) = agent {
            crate::agents::apply(agent_id, config, &mut record.setup);
        }
        record.project_id = project_id.clone();
        record.automation_id = Some(id.clone());
        record.title = form.name.clone();
        let now = Utc::now();
        let mut automation = Automation {
            id: id.clone(),
            name: form.name,
            schedule: form.schedule,
            instructions: form.instructions,
            project_id,
            session_id: record.id.clone(),
            enabled: form.enabled,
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
        self.sessions.insert(0, session.clone());
        Ok((id, session))
    }

    /// Applies `form` to automation `id`; runs already going finish as they
    /// started, and the changes apply from the next.
    pub(super) fn save_automation(
        &mut self,
        id: &str,
        form: AutomationForm,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut automation = self
            .automations
            .read(cx)
            .get(id)
            .cloned()
            .ok_or("This automation no longer exists.")?;
        let moved = form.project_id != automation.project_id;
        let location = if moved {
            Some(self.automation_location(id, form.project_id.as_deref())?)
        } else {
            None
        };
        automation.name = form.name;
        automation.schedule = form.schedule;
        automation.instructions = form.instructions;
        automation.enabled = form.enabled;
        if let Some((_, project_id)) = &location {
            automation.project_id = project_id.clone();
        }
        automation.reschedule(Utc::now());
        self.automation_retries.remove(id);
        let name = automation.name.clone();
        let session_id = automation.session_id.clone();
        self.automations
            .update(cx, |a, cx| a.update(automation, cx))
            .map_err(|e| format!("Cannot save the automation: {e:#}"))?;
        if let Some(session) = self.session_by_id(&session_id, cx) {
            session.update(cx, |s, cx| {
                s.record.title = name;
                if let Some((cwd, project_id)) = location {
                    s.record.cwd = cwd;
                    s.record.project_id = project_id;
                    // A process started in the old folder can't move; the
                    // next run starts a new one anyway.
                    if s.has_process() && !s.is_busy() {
                        s.stop(cx);
                    }
                }
                s.save();
                cx.notify();
            });
        }
        cx.notify();
        Ok(())
    }

    /// Asks, then deletes automation `id` and its chat.
    pub(super) fn delete_automation(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.automations.read(cx).get(&id).map(|a| a.name.clone()) else {
            return;
        };
        let this = cx.entity().downgrade();
        crate::confirm::Confirm::new(format!("Delete “{name}”?"), "Delete")
            .item(
                gpui_kit::assets::IconName::Clock,
                "The automation and its schedule",
            )
            .item(
                gpui_kit::assets::IconName::MessageSquare,
                "Its chat history",
            )
            .irreversible()
            .open(window, cx, move |window, cx| {
                // Close this alert and the automation dialog under it.
                window.close_dialog(cx);
                window.close_dialog(cx);
                this.update(cx, |this, cx| this.delete_automation_now(&id, window, cx))
                    .ok();
                false
            });
    }

    pub(super) fn delete_automation_now(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.automation_session(id, cx);
        // Picked while it's still listed.
        let next = self.automation_after(id, cx);
        // Removed first: a saved removal can be undone if the chat stays.
        let automation = match self.automations.update(cx, |a, cx| a.remove(id, cx)) {
            Ok(automation) => automation,
            Err(error) => {
                window.push_notification(format!("Could not delete the automation: {error:#}"), cx);
                return;
            }
        };
        if let Some(session) = &session {
            session.update(cx, |s, cx| s.detach_for_deletion(cx));
            let session_id = session.read(cx).id().to_string();
            // Its runs' usage stays in the analytics.
            let entry = self.session_archive_entry(session, cx);
            let deleted = crate::archive::upsert(&[entry])
                .map_err(|e| e.context("Cannot keep its usage"))
                .and_then(|()| store::delete_session(&session_id));
            if let Err(error) = deleted {
                session.update(cx, |s, cx| s.restore_after_delete_failure(cx));
                if let Some(automation) = automation
                    && let Err(error) = self.automations.update(cx, |a, cx| a.add(automation, cx))
                {
                    tracing::warn!("restoring automation {id}: {error:#}");
                }
                window.push_notification(format!("Could not delete the chat: {error:#}"), cx);
                return;
            }
        }
        self.automation_retries.remove(id);
        let Some(session) = session else {
            cx.notify();
            return;
        };
        let session_id = session.read(cx).id().to_string();
        self.forget_wakeups(&session_id, cx);
        self.end_computer_use(
            &session_id,
            crate::computer_use::EndReason::SessionClosed,
            cx,
        );
        self.forget_draft(&session_id);
        self.forget_canvas_tabs(&format!("session:{session_id}"), cx);
        self.sessions.retain(|s| s != &session);
        if self.settings.active_session.as_deref() == Some(&session_id) {
            self.settings.active_session = None;
        }
        if self.active.as_ref() == Some(&session) {
            self.switch_chat_search(None, cx);
            self.active = None;
            match next {
                Some(next) => self.activate(next, window, cx),
                None => {
                    let project = automation.and_then(|a| a.project_id);
                    self.open_after_deleting(project, window, cx);
                }
            }
        }
        self.save_settings();
        cx.notify();
    }

    /// The automations that run in project `project_id`.
    pub(super) fn project_automations(&self, project_id: &str, cx: &App) -> Vec<String> {
        self.automations
            .read(cx)
            .all()
            .iter()
            .filter(|a| a.project_id.as_deref() == Some(project_id))
            .map(|a| a.id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The glob import above would resolve `#[test]` to `gpui_kit::test`.
    use ::core::prelude::v1::test;
    use gpui_kit::HeadlessAppContext;
    use gpui_kit::component::{Theme, ThemeMode};
    use gpui_kit::test::TestWindowExt as _;
    use std::sync::Arc;

    /// Opens a workspace on the current data folder and runs `f` in it.
    /// `Workspace::new` starts the provider hub on a Tokio runtime, which the
    /// deterministic `TestAppContext` rejects, so this renders headlessly.
    fn with_workspace(
        mode: ThemeMode,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
    ) -> (HeadlessAppContext, AnyWindowHandle, Entity<Workspace>) {
        let mut cx = HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(crate::assets::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            gpui_kit::init(cx);
            design::init(cx);
            Theme::change(mode, None, cx);
        });
        let mut workspace = None;
        let handle = cx
            .open_window(size(px(1100.), px(700.)), |window, cx| {
                let view = cx.new(|cx| Workspace::new(window, cx));
                workspace = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap();
        cx.run_until_parked();
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            workspace.update(cx, |w, cx| f(w, window, cx))
        })
        .unwrap();
        cx.run_until_parked();
        (cx, handle.into(), workspace)
    }

    fn form(project_id: Option<String>) -> AutomationForm {
        AutomationForm {
            name: "Triage".into(),
            schedule: "0 9 * * *".into(),
            instructions: "Triage new issues.".into(),
            project_id,
            enabled: true,
        }
    }

    fn notices(session: &Entity<Session>, cx: &App) -> Vec<String> {
        session
            .read(cx)
            .record
            .items
            .iter()
            .filter_map(|i| match i {
                store::ChatItem::Notice { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    #[ignore = "requires Vulkan; writes isolated screenshots under target/automation-ui-test"]
    fn automations_list_apart_from_their_project() {
        let output =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/automation-ui-test");
        std::fs::create_dir_all(&output).unwrap();
        for (appearance, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let temp = tempfile::tempdir().unwrap();
            let _data = store::TestDataDir::new(temp.path().join("data"));
            let project = ProjectRecord::new("Project".into(), temp.path().into());
            store::save_projects(std::slice::from_ref(&project)).unwrap();
            let (mut cx, handle, workspace) = with_workspace(mode, |w, window, cx| {
                w.create_automation(form(Some(project.id.clone())), window, cx)
                    .unwrap();
                let alone = AutomationForm {
                    name: "Weekly report".into(),
                    enabled: false,
                    ..form(None)
                };
                w.create_automation(alone, window, cx).unwrap();
                let all = w.automations.read(cx).all().to_vec();
                assert_eq!(all.len(), 2);
                let triage = all.iter().find(|a| a.name == "Triage").unwrap();
                let alone = all.iter().find(|a| a.name == "Weekly report").unwrap();
                assert!(triage.next_run_at.is_some());
                assert_eq!(alone.next_run_at, None, "paused");
                let session = w.session_by_id(&alone.session_id, cx).unwrap();
                assert_eq!(session.read(cx).record.project_id, None);
                assert_eq!(session.read(cx).record.cwd, automations::folder(&alone.id));
                assert!(automations::folder(&alone.id).is_dir());
                let session = w.session_by_id(&triage.session_id, cx).unwrap();
                assert_eq!(session.read(cx).record.cwd, project.path);
                // Listed under Automations, not among the project's sessions.
                assert!(
                    w.project_sessions(&project.id, cx).iter().all(|s| s
                        .read(cx)
                        .record
                        .automation_id
                        .is_none())
                );
                w.settings.sidebar_unfolded.clear();
                w.settings.automations_unfolded = true;
                let titles: Vec<String> = w
                    .sidebar_sessions(cx)
                    .iter()
                    .map(|s| s.read(cx).record.title.clone())
                    .collect();
                assert_eq!(titles[..2], ["Triage", "Weekly report"]);
                // The chats survive a restart.
                let restored = super::super::initialization::restore();
                assert_eq!(
                    restored
                        .records
                        .iter()
                        .filter(|r| r.automation_id.is_some())
                        .count(),
                    2
                );
                assert_eq!(
                    restored.projects.len(),
                    1,
                    "no project for the private folder"
                );
                w.activate(session, window, cx);
            });
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                .unwrap();
            let shot = |cx: &mut HeadlessAppContext, name: &str| {
                cx.update_window(handle, |_, window, cx| window.render_frame(cx))
                    .unwrap();
                cx.capture_screenshot(handle)
                    .unwrap()
                    .save(output.join(format!("{name}-{appearance}.png")))
                    .unwrap();
            };
            shot(&mut cx, "sidebar");
            cx.update_window(handle, |_, window, cx| {
                workspace.update(cx, |w, cx| {
                    let id = w.automations.read(cx).all()[0].id.clone();
                    w.open_automation_dialog(Some(id), window, cx);
                })
            })
            .unwrap();
            cx.run_until_parked();
            shot(&mut cx, "dialog");
            cx.update_window(handle, |_, window, cx| {
                window.close_dialog(cx);
                workspace.update(cx, |w, cx| w.toggle_sidebar(cx));
            })
            .unwrap();
            cx.run_until_parked();
            shot(&mut cx, "rail");
        }
    }

    #[test]
    #[ignore = "requires Vulkan"]
    fn deleting_removes_the_chat() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let _ = with_workspace(ThemeMode::Light, |w, window, cx| {
            w.create_automation(form(None), window, cx).unwrap();
            let automation = w.automations.read(cx).all()[0].clone();
            w.delete_automation_now(&automation.id, window, cx);
            assert!(w.session_by_id(&automation.session_id, cx).is_none());
            assert!(w.automations.read(cx).all().is_empty());
            let restored = super::super::initialization::restore();
            assert!(
                !restored
                    .records
                    .iter()
                    .any(|r| r.id == automation.session_id)
            );
        });
    }

    #[test]
    #[ignore = "requires Vulkan"]
    fn due_runs_skip_while_busy_and_give_up_after_retries() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().join("data"));
        let _ = with_workspace(ThemeMode::Light, |w, window, cx| {
            w.create_automation(form(None), window, cx).unwrap();
            let mut automation = w.automations.read(cx).all()[0].clone();
            let session = w.session_by_id(&automation.session_id, cx).unwrap();
            let now = Utc::now();
            let due_at = now - chrono::Duration::minutes(1);
            automation.next_run_at = Some(due_at);
            w.automations
                .update(cx, |a, cx| a.update(automation.clone(), cx))
                .unwrap();

            // A run still going: this one is skipped and the next scheduled.
            session.update(cx, |s, _| s.queue.push("still going".into()));
            w.fire_due_automations(now, window, cx);
            let after = w.automations.read(cx).get(&automation.id).cloned().unwrap();
            assert!(after.next_run_at.is_some_and(|at| at > now));
            assert_eq!(after.last_run_at, None);
            assert!(notices(&session, cx)[0].starts_with("Skipped the run scheduled for"));
            session.update(cx, |s, _| s.queue.clear());

            // No model to run with: retried, then given up until the next time.
            w.automations
                .update(cx, |a, cx| a.update(automation.clone(), cx))
                .unwrap();
            session.update(cx, |s, _| s.record.setup.model = None);
            let mut at = now;
            for attempt in 1..=GIVE_UP_AFTER_ATTEMPTS {
                w.fire_due_automations(at, window, cx);
                let next = w
                    .automations
                    .read(cx)
                    .get(&automation.id)
                    .unwrap()
                    .next_run_at;
                if attempt < GIVE_UP_AFTER_ATTEMPTS {
                    assert_eq!(next, Some(due_at), "attempt {attempt} retries");
                    at = w.automation_retries[&automation.id].next_try.unwrap();
                } else {
                    assert!(next.is_some_and(|n| n > at), "gives up after {attempt}");
                }
            }
            assert!(!w.automation_retries.contains_key(&automation.id));
            assert!(
                notices(&session, cx)
                    .last()
                    .unwrap()
                    .starts_with("Couldn't start the run of \"Triage\"")
            );
        });
    }
}
