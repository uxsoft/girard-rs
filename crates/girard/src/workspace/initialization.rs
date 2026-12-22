//! Restore persisted projects, tickets, and transcripts before creating views.
use super::*;
pub(super) struct Restored {
    pub settings: Settings,
    pub projects: Vec<ProjectRecord>,
    pub records: Vec<SessionRecord>,
    pub tickets: Vec<crate::kanban::Ticket>,
    pub workflow_error: Option<String>,
    /// Ticket files that couldn't be read and are left out of the board.
    pub skipped_tickets: usize,
}
pub(super) fn restore() -> Restored {
    let _span = crate::perf::span("restore");
    let settings = store::load_settings();
    let mut projects = store::load_projects();
    let (mut records, load_stats) =
        store::load_sessions_measured(store::Load::Only(settings.ui.active_session.as_deref()));
    restore_automation_sessions(&settings, &projects, &mut records);
    // With projects.json unreadable, sessions keep the projects they name:
    // giving them new ones would outlive the user's fix of the file.
    let projects_known = !store::projects_unreadable();
    let changed = if projects_known {
        store::assign_projects(&mut projects, &mut records)
    } else {
        Vec::new()
    };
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
    let (mut tickets, skipped, workflow_error) = match loaded_tickets {
        Ok(loaded) => (loaded.tickets, loaded.skipped, None),
        Err(error) => (
            Vec::new(),
            Vec::new(),
            Some(format!("Cannot load Kanban records: {error:#}")),
        ),
    };
    // Files copied for a ticket that was never saved, as when Girard quit
    // with a new ticket's dialog open.
    if workflow_error.is_none() {
        crate::kanban::attachments::sweep_orphans(|id| {
            tickets.iter().any(|t| t.id == id) || skipped.iter().any(|s| s == id)
        });
    }
    if projects_known {
        add_missing_orchestrators(&mut projects, &mut records, settings.fallback_setup());
    }
    // Tickets keep their sessions' token use, including that of the
    // sessions dropped below.
    if workflow_error.is_none() {
        crate::workspace::kanban_ui::usage::carry_usage(&mut tickets, &records);
    }
    // A reviewer lives as long as its ticket's review, until the ticket is
    // Done.
    let retired = if workflow_error.is_none() {
        retire_done_reviewers(&mut tickets, &records)
    } else {
        HashSet::new()
    };
    records.retain(|r| {
        let kept = !retired.contains(&r.id) && reviewer_kept(r, &tickets, &skipped);
        if !kept && let Err(e) = store::delete_session(&r.id) {
            tracing::warn!("Cannot delete orphaned reviewer session: {e:#}");
        }
        kept
    });
    interrupt_reviews(&mut tickets);
    crate::workspace::kanban_ui::worktree_setup::interrupt_setups(&mut tickets, &mut records);
    for record in &mut records {
        if record.is_orchestrator() {
            record.workflow_blocked = false;
        }
        if let Some(ticket) = tickets.iter().find(|t| t.session_id == record.id) {
            record.ticket = Some(ticket.stage.phase());
            record.workflow_blocked = ticket.deletion_pending
                || !ticket.prepared
                || ticket.stage == crate::kanban::Stage::Done;
        }
    }
    if workflow_error.is_some() {
        for record in &mut records {
            if record.project_id.is_some() && record.automation_id().is_none() {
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
        skipped_tickets: skipped.len(),
    }
}

/// Gives each project without an Orchestrator a new one, such as a project
/// [`store::assign_projects`] made for a session of an unknown folder.
fn add_missing_orchestrators(
    projects: &mut [ProjectRecord],
    records: &mut Vec<SessionRecord>,
    defaults: AgentSetup,
) {
    let mut changed = false;
    for project in projects
        .iter_mut()
        .filter(|p| p.orchestrator_session_id.is_none())
    {
        let mut record = SessionRecord::new(project, defaults.clone());
        record.role = crate::store::SessionRole::Orchestrator;
        record.title = "Orchestrator".into();
        if let Err(e) = store::save_session(&record) {
            tracing::warn!("Cannot save Orchestrator: {e:#}");
            continue;
        }
        project.orchestrator_session_id = Some(record.id.clone());
        records.push(record);
        changed = true;
    }
    if changed && let Err(e) = store::save_projects(projects) {
        tracing::warn!("{e:#}");
    }
}

/// Keeps the turns of the reviewers Done tickets still have on the ticket,
/// for those from before reviewers went with Done or whose deletion didn't
/// finish. Returns the reviewers to delete: those whose turns were saved.
fn retire_done_reviewers(
    tickets: &mut [crate::kanban::Ticket],
    records: &[SessionRecord],
) -> HashSet<String> {
    let mut retired = HashSet::new();
    for ticket in tickets
        .iter_mut()
        .filter(|t| t.stage == crate::kanban::Stage::Done)
    {
        let Some(review) = &mut ticket.review else {
            continue;
        };
        let Some(record) = records.iter().find(|r| r.id == review.session_id) else {
            continue;
        };
        review.days = crate::archive::session_days(record);
        let id = record.id.clone();
        match ticket.save() {
            Ok(()) => {
                retired.insert(id);
            }
            Err(e) => tracing::warn!("Cannot keep the code review's turns: {e:#}"),
        }
    }
    retired
}

/// Whether `record` stays at startup: any session but a reviewer, and a
/// reviewer while its ticket's review, running or finished, is still its.
/// The reviewer of a ticket that couldn't be read (`skipped`) stays too.
fn reviewer_kept(
    record: &SessionRecord,
    tickets: &[crate::kanban::Ticket],
    skipped: &[String],
) -> bool {
    let Some(ticket) = record.review_of() else {
        return true;
    };
    if skipped.iter().any(|s| s == ticket) {
        return true;
    }
    tickets.iter().any(|t| {
        t.id == ticket
            && t.review
                .as_ref()
                .is_some_and(|review| review.session_id == record.id)
    })
}

/// A review still running when Girard closed lost its reviewer's process; it
/// can be retried.
fn interrupt_reviews(tickets: &mut [crate::kanban::Ticket]) {
    for ticket in tickets {
        if let Some(review) = &mut ticket.review
            && review.status == crate::kanban::ReviewStatus::Running
        {
            review.status = crate::kanban::ReviewStatus::Failed;
            review.error = Some("The code review was interrupted when Girard closed.".into());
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
        r.automation_id()
            .is_none_or(|id| automations.iter().any(|a| a.id == id))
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
        let mut recovered = SessionRecord::new(&folder, settings.fallback_setup());
        recovered.id = automation.session_id.clone();
        recovered.project_id = project.map(|p| p.id.clone());
        recovered.role = crate::store::SessionRole::Automation(automation.id.clone());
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
    fn unreadable_projects_leave_sessions_their_projects() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().to_path_buf());
        let folder = temp.path().join("repo");
        std::fs::create_dir_all(&folder).unwrap();
        let project = ProjectRecord::new("P".into(), folder);
        let chat = SessionRecord::new(&project, AgentSetup::default());
        store::save_session(&chat).unwrap();
        std::fs::write(temp.path().join("projects.json"), "{ broken").unwrap();

        let restored = restore();
        assert!(restored.projects.is_empty());
        // No made-up project, and no Orchestrator for one.
        assert_eq!(restored.records.len(), 1);
        let saved = store::load_sessions();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].project_id.as_deref(), Some(project.id.as_str()));
        assert_eq!(
            std::fs::read_to_string(temp.path().join("projects.json")).unwrap(),
            "{ broken"
        );
    }

    #[::core::prelude::v1::test]
    fn finished_tickets_keep_their_reviewer() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut ticket = Ticket::new(&project, "T".into(), "".into(), AgentSetup::default());
        ticket.set_stage(Stage::Done);
        let mut reviewer = SessionRecord::new(&project, AgentSetup::default());
        reviewer.role = crate::store::SessionRole::Reviewer {
            ticket: ticket.id.clone(),
            done: false,
        };
        let mut replaced = reviewer.clone();
        replaced.id = "replaced".into();
        ticket.review = Some(Review::running(reviewer.id.clone()));
        let id = ticket.id.clone();
        let tickets = vec![ticket];

        assert!(reviewer_kept(&reviewer, &tickets, &[]));
        assert!(!reviewer_kept(&replaced, &tickets, &[]));
        assert!(!reviewer_kept(&reviewer, &[], &[]));
        let plain = SessionRecord::new(&project, AgentSetup::default());
        assert!(reviewer_kept(&plain, &[], &[]));
        // A ticket that couldn't be read keeps its reviewer for when it can.
        assert!(reviewer_kept(&reviewer, &[], &[id]));
    }

    #[::core::prelude::v1::test]
    fn done_tickets_drop_their_reviewer_and_keep_its_days() {
        let temp = tempfile::tempdir().unwrap();
        let _data = store::TestDataDir::new(temp.path().to_path_buf());
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let footer = crate::store::ChatItem::Result {
            is_error: false,
            duration_ms: 1000,
            num_turns: 1,
            input_tokens: 10,
            output_tokens: 5,
            cached_tokens: 0,
            at: Some(chrono::Utc::now()),
            model: Some("m".into()),
            harness: None,
            timing: None,
            files: Vec::new(),
        };
        let mut records = Vec::new();
        let mut tickets = Vec::new();
        for stage in [Stage::Done, Stage::CodeReview] {
            let mut ticket = Ticket::new(&project, "T".into(), "".into(), AgentSetup::default());
            ticket.set_stage(stage);
            let mut reviewer = SessionRecord::new(&project, AgentSetup::default());
            reviewer.role = crate::store::SessionRole::Reviewer {
                ticket: ticket.id.clone(),
                done: false,
            };
            reviewer.items =
                crate::transcript::Transcript::from(vec![footer.clone(), footer.clone()]);
            ticket.review = Some(Review::running(reviewer.id.clone()));
            records.push(reviewer);
            tickets.push(ticket);
        }

        let retired = retire_done_reviewers(&mut tickets, &records);
        assert_eq!(retired, HashSet::from([records[0].id.clone()]));
        let days = &tickets[0].review.as_ref().unwrap().days;
        assert_eq!(days.iter().map(|d| d.turns).sum::<u32>(), 2);
        assert!(tickets[1].review.as_ref().unwrap().days.is_empty());
        // The ticket file keeps them, and doing it again changes nothing.
        let saved = crate::kanban::load().unwrap().tickets;
        let done = saved.iter().find(|t| t.id == tickets[0].id).unwrap();
        assert_eq!(done.review, tickets[0].review);
        let before = tickets[0].review.clone();
        retire_done_reviewers(&mut tickets, &records);
        assert_eq!(tickets[0].review, before);
    }
}
