//! Restore persisted projects, assistants, tickets, and transcripts before creating views.
use super::*;
pub(super) struct Restored {
    pub settings: Settings,
    pub projects: Vec<ProjectRecord>,
    pub records: Vec<SessionRecord>,
    pub tickets: Vec<crate::kanban::Ticket>,
    pub workflow_error: Option<String>,
}
pub(super) fn restore() -> Restored {
    let _span = crate::perf::span("restore");
    let mut settings = store::load_settings();
    for tabs in settings.canvas_tabs.values_mut() {
        tabs.route_files();
    }
    let mut projects = store::load_projects();
    let (mut records, load_stats) =
        store::load_sessions_measured(store::Load::Only(settings.active_session.as_deref()));
    let migrated = assistants::migrate_legacy(&mut settings, &mut records);
    for &ix in &migrated.sessions {
        if let Err(err) = store::save_session(&records[ix]) {
            tracing::warn!("{err:#}");
        }
    }
    if migrated.settings
        && let Err(err) = store::save_settings(&settings)
    {
        tracing::warn!("{err:#}");
    }
    let registry = assistants::load_registry();
    for assistant in registry.iter().filter(|a| !a.removed) {
        if !records.iter().any(|r| r.id == assistant.session_id) {
            let project =
                ProjectRecord::new(store::folder_name(&assistant.path), assistant.path.clone());
            let mut recovered = SessionRecord::new(
                &project,
                AgentSetup {
                    agent: None,
                    effort: None,
                    harness: settings.last_harness.unwrap_or_default(),
                    provider: settings
                        .last_provider
                        .clone()
                        .unwrap_or_else(|| providers::COPILOT_ID.into()),
                    model: settings.last_model.clone(),
                    mode: String::new(),
                },
            );
            recovered.id = assistant.session_id.clone();
            recovered.project_id = None;
            recovered.assistant_id = Some(assistant.id.clone());
            recovered.setup.mode = harnesses::get(recovered.setup.harness).default_mode();
            recovered.title = project.name;
            if let Err(e) = store::save_session(&recovered) {
                tracing::warn!("Cannot recover assistant chat: {e:#}");
            }
            records.push(recovered);
        }
    }
    // Removed assistants retain their transcript without appearing as orphan projects.
    records.retain(|r| {
        r.assistant_id
            .as_ref()
            .is_none_or(|id| registry.iter().any(|a| &a.id == id && !a.removed))
    });
    restore_automation_sessions(&settings, &projects, &mut records);
    let changed = store::assign_projects(&mut projects, &mut records);
    if !changed.is_empty() {
        for &ix in &changed {
            if let Err(err) = store::save_session(&records[ix]) {
                tracing::warn!("{err:#}");
            }
        }
        if let Err(err) = store::save_projects(&projects) {
            tracing::warn!("{err:#}");
        }
    }
    let kanban_load = crate::perf::span("kanban_load");
    let loaded_tickets = crate::kanban::load();
    drop(kanban_load);
    let (mut tickets, mut workflow_error) = match loaded_tickets {
        Ok(tickets) => (tickets, None),
        Err(error) => (
            Vec::new(),
            Some(format!("Cannot load Kanban records: {error:#}")),
        ),
    };
    let defaults = AgentSetup {
        agent: None,
        effort: None,
        harness: settings.last_harness.unwrap_or_default(),
        provider: settings
            .last_provider
            .clone()
            .unwrap_or_else(|| providers::COPILOT_ID.into()),
        model: settings.last_model.clone(),
        mode: harnesses::get(settings.last_harness.unwrap_or_default()).default_mode(),
    };
    if workflow_error.is_none()
        && let Err(error) =
            crate::kanban::migrate(&mut projects, &mut records, &mut tickets, defaults)
    {
        workflow_error = Some(format!("Kanban migration failed: {error:#}"));
    }
    // Tickets keep their sessions' token use, including that of the
    // sessions dropped below.
    if workflow_error.is_none() {
        crate::workspace::kanban_ui::usage::carry_usage(&mut tickets, &records);
    }
    // A reviewer lives as long as its ticket's review, and stays with a
    // finished ticket.
    records.retain(|r| {
        let kept = reviewer_kept(r, &tickets);
        if !kept && let Err(e) = store::delete_session(&r.id) {
            tracing::warn!("Cannot delete orphaned reviewer session: {e:#}");
        }
        kept
    });
    interrupt_reviews(&mut tickets);
    crate::workspace::kanban_ui::worktree_setup::interrupt_setups(&mut tickets, &mut records);
    for record in &mut records {
        if record.project_orchestrator {
            record.workflow_blocked = false;
            // Earlier versions titled the Orchestrator "Master".
            if record.title == "Master" {
                record.title = "Orchestrator".into();
                if let Err(e) = store::save_session(record) {
                    tracing::warn!("Cannot rename Master session: {e:#}");
                }
            }
        }
        if let Some(ticket) = tickets.iter().find(|t| t.session_id == record.id) {
            record.ticket = ticket.stage.phase();
            record.workflow_blocked = ticket.deletion_pending
                || !ticket.prepared
                || ticket.stage == crate::kanban::Stage::Done;
        }
    }
    if workflow_error.is_some() {
        for record in &mut records {
            if record.project_id.is_some() && record.automation_id.is_none() {
                record.workflow_blocked = true;
            }
        }
    }
    crate::perf::mark_with("restore_done", || {
        format!("{load_stats} tickets={}", tickets.len())
    });
    Restored {
        settings,
        projects,
        records,
        tickets,
        workflow_error,
    }
}

/// Whether `record` stays at startup: any session but a reviewer, and a
/// reviewer while its ticket's review, running or finished, is still its.
fn reviewer_kept(record: &SessionRecord, tickets: &[crate::kanban::Ticket]) -> bool {
    let Some(ticket) = &record.review_of else {
        return true;
    };
    tickets.iter().any(|t| {
        &t.id == ticket
            && t.review
                .as_ref()
                .is_some_and(|review| review.session_id == record.id)
    })
}

/// A review still running when Wisp closed lost its reviewer's process; it
/// can be retried.
fn interrupt_reviews(tickets: &mut [crate::kanban::Ticket]) {
    for ticket in tickets {
        if let Some(review) = &mut ticket.review
            && review.status == crate::kanban::ReviewStatus::Running
        {
            review.status = crate::kanban::ReviewStatus::Failed;
            review.error = Some("The code review was interrupted when Wisp closed.".into());
            if let Err(e) = ticket.save() {
                tracing::warn!("Cannot save interrupted code review: {e:#}");
            }
        }
    }
}

/// Drops the chats of deleted automations and starts a new chat for an
/// automation whose chat is missing.
fn restore_automation_sessions(
    settings: &Settings,
    projects: &[ProjectRecord],
    records: &mut Vec<SessionRecord>,
) {
    let automations = crate::automations::load();
    records.retain(|r| {
        r.automation_id
            .as_ref()
            .is_none_or(|id| automations.iter().any(|a| &a.id == id))
    });
    for automation in &automations {
        if records.iter().any(|r| r.id == automation.session_id) {
            continue;
        }
        let project = automation
            .project_id
            .as_ref()
            .and_then(|id| projects.iter().find(|p| &p.id == id));
        let folder = match project {
            Some(p) => p.clone(),
            None => ProjectRecord::new(
                automation.name.clone(),
                crate::automations::folder(&automation.id),
            ),
        };
        let harness = settings.last_harness.unwrap_or_default();
        let mut recovered = SessionRecord::new(
            &folder,
            AgentSetup {
                agent: None,
                effort: None,
                harness,
                provider: settings
                    .last_provider
                    .clone()
                    .unwrap_or_else(|| providers::COPILOT_ID.into()),
                model: settings.last_model.clone(),
                mode: harnesses::get(harness).default_mode(),
            },
        );
        recovered.id = automation.session_id.clone();
        recovered.project_id = project.map(|p| p.id.clone());
        recovered.automation_id = Some(automation.id.clone());
        recovered.title = automation.name.clone();
        if project.is_none()
            && let Err(e) = std::fs::create_dir_all(&recovered.cwd)
        {
            tracing::warn!("Cannot create automation folder: {e:#}");
        }
        if let Err(e) = store::save_session(&recovered) {
            tracing::warn!("Cannot recover automation chat: {e:#}");
        }
        records.push(recovered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kanban::{Review, Stage, Ticket};
    use crate::store::{AgentSetup, ProjectRecord};

    #[::core::prelude::v1::test]
    fn finished_tickets_keep_their_reviewer() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut ticket = Ticket::new(&project, "T".into(), "".into(), AgentSetup::default());
        ticket.stage = Stage::Done;
        let mut reviewer = SessionRecord::new(&project, AgentSetup::default());
        reviewer.review_of = Some(ticket.id.clone());
        let mut replaced = reviewer.clone();
        replaced.id = "replaced".into();
        ticket.review = Some(Review::running(reviewer.id.clone()));
        let tickets = vec![ticket];

        assert!(reviewer_kept(&reviewer, &tickets));
        assert!(!reviewer_kept(&replaced, &tickets));
        assert!(!reviewer_kept(&reviewer, &[]));
        let plain = SessionRecord::new(&project, AgentSetup::default());
        assert!(reviewer_kept(&plain, &[]));
    }
}
