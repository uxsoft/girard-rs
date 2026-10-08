use super::*;

/// Metadata migration; the UI prepares converted worktrees in the background before chats can run.
pub fn migrate(
    projects: &mut [ProjectRecord],
    records: &mut Vec<SessionRecord>,
    tickets: &mut Vec<Ticket>,
    defaults: SessionDefaults,
) -> Result<()> {
    if !projects.iter().any(|p| p.master_session_id.is_none()) {
        return Ok(());
    }
    let backup = store::data_dir().join("backups/pre-kanban.json");
    if !backup.exists() {
        store::write_atomic(
            &backup,
            &serde_json::to_vec_pretty(&(projects.to_vec(), records.clone()))?,
        )?;
    }
    for project in projects
        .iter_mut()
        .filter(|p| p.master_session_id.is_none())
    {
        let master = records
            .iter()
            .filter(|r| {
                r.project_id.as_deref() == Some(&project.id)
                    && r.ticket_stage.is_none()
                    && !tickets
                        .iter()
                        .any(|t| t.deletion_pending && t.session_id == r.id)
            })
            .max_by_key(|r| r.updated_at)
            .map(|r| r.id.clone());
        let master = master.unwrap_or_else(|| {
            let r = SessionRecord::new(project, defaults.clone());
            let id = r.id.clone();
            records.push(r);
            id
        });
        for record in records
            .iter_mut()
            .filter(|r| r.project_id.as_deref() == Some(&project.id))
        {
            if tickets
                .iter()
                .any(|t| t.deletion_pending && t.session_id == record.id)
            {
                continue;
            }
            if record.id == master {
                record.title = "Master".into();
                record.project_master = true;
                record.workflow_blocked = false;
            } else {
                if !tickets.iter().any(|t| t.session_id == record.id) {
                    let prompt = record
                        .items
                        .iter()
                        .find_map(|i| {
                            if let ChatItem::User { text, .. } = i {
                                Some(text.clone())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_else(|| record.title.clone());
                    let mut ticket = Ticket::new(
                        project,
                        record.title.clone(),
                        prompt,
                        SessionDefaults {
                            effort: record.effort.clone(),
                            harness: record.harness,
                            provider: record.provider.clone(),
                            model: record.model.clone(),
                            mode: record.mode.clone(),
                        },
                    );
                    if Some(ticket.execution_mode.clone())
                        == crate::harnesses::get(ticket.harness).plan_mode()
                    {
                        ticket.execution_mode =
                            crate::harnesses::get(ticket.harness).default_mode();
                    }
                    ticket.stage = Stage::InProgress;
                    ticket.session_id = record.id.clone();
                    ticket.initial_sent = true;
                    ticket.base = head(&project.path).ok();
                    if ticket.base.is_none() {
                        ticket.error = Some("Migration requires a committed Git checkout".into());
                    }
                    ticket.save()?;
                    tickets.push(ticket);
                }
                let ticket = tickets
                    .iter()
                    .find(|t| t.session_id == record.id)
                    .context("Migrated ticket is missing")?;
                record.cwd = ticket.worktree.clone();
                record.ticket_stage = Some(Stage::InProgress);
                record.workflow_blocked = true;
                record.harness_session_id = None;
                record.mode = ticket.execution_mode.clone();
            }
            store::save_session(record)?;
        }
        project.master_session_id = Some(master);
    }
    store::save_projects(projects)
}
