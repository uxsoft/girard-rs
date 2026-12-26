use super::*;

impl Workspace {
    pub(in crate::workspace) fn prepare_pending_tickets(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workflow.workflow_error.is_some() {
            return;
        }
        let ids = self
            .workflow
            .tickets
            .iter()
            .filter(|t| {
                !t.deletion_pending
                    && t.stage == Stage::InProgress
                    && !t.prepared
                    && t.base.is_some()
                    && t.error.is_none()
            })
            .map(|t| t.id.clone())
            .collect::<Vec<_>>();
        for id in ids {
            self.run_ticket_operation(&id, false, window, cx);
        }
    }

    /// Gives the project an Orchestrator when it has none, and returns the
    /// one it made.
    pub(in crate::workspace) fn ensure_orchestrator(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Session>> {
        let project = self.project(project_id).cloned()?;
        if project.orchestrator_session_id.is_some() {
            return None;
        }
        let mut record = SessionRecord::new(&project, self.defaults(cx));
        record.role = crate::store::SessionRole::Orchestrator;
        record.title = "Orchestrator".into();
        if let Err(error) = store::save_session(&record) {
            crate::notices::report_failure(window, "save Orchestrator", &error, cx);
            return None;
        }
        let id = record.id.clone();
        let session = cx.new(|cx| Session::new(record, cx));
        self._subscriptions
            .extend(Self::watch_session(&session, window, cx));
        self.sessions.push(session.clone());
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
            p.orchestrator_session_id = Some(id);
        }
        self.save_projects();
        Some(session)
    }
    pub(in crate::workspace) fn open_board(&mut self, project_id: &str, cx: &mut Context<Self>) {
        self.show_pane(MainPane::Board(project_id.to_string()), cx);
        self.settings.ui.project_last_session.remove(project_id);
        self.unfold_project(project_id);
        self.remember_target(crate::palette::Target::Project(project_id.to_string()));
        self.save_settings();
        self.request_issue_sync(project_id, cx);
        cx.notify();
    }
    pub(in crate::workspace) fn ticket_session(
        &self,
        ticket: &Ticket,
        cx: &App,
    ) -> Option<Entity<Session>> {
        self.session_by_id(&ticket.session_id, cx)
    }
    /// The settings a new ticket starts with: those of the last ticket created
    /// while still available, else the workspace defaults; never plan mode
    /// since planning always starts there anyway.
    pub(in crate::workspace) fn new_ticket_defaults(&self, cx: &App) -> AgentSetup {
        if let Some(last) = &self.settings.last_ticket {
            let hub = self.hub.read(cx);
            let h = harnesses::get(last.harness);
            if harnesses::binary(last.harness).is_some() && hub.harness_usable(last.harness) {
                let (provider, model) = match hub.default_choice(
                    last.harness,
                    Some(&last.provider),
                    last.model.as_deref(),
                ) {
                    Some(c) => (c.provider_id, Some(c.model.id)),
                    None => (last.provider.clone(), None),
                };
                let unsupported = hub.unsupported_modes(&provider, model.as_deref());
                let mode = if harnesses::modes_for(last.harness, &unsupported)
                    .iter()
                    .any(|m| m.id == last.mode)
                    && !h.is_plan_mode(&last.mode)
                {
                    last.mode.clone()
                } else {
                    harnesses::default_mode_for(last.harness, &unsupported)
                };
                let caps = hub.effort_capabilities(last.harness, &provider, model.as_deref());
                let effort = last
                    .effort
                    .clone()
                    .filter(|e| caps.as_ref().is_some_and(|c| c.supports(e)));
                let mut setup = AgentSetup {
                    agent: None,
                    effort,
                    harness: last.harness,
                    provider,
                    model,
                    mode,
                };
                // The last ticket's agent, while it still exists.
                if let Some(id) = &last.agent
                    && let Some(agents) = crate::agents::try_hub(cx)
                    && let Some(config) = agents.read(cx).config(id)
                {
                    crate::agents::apply(id, config, &mut setup);
                    let unsupported =
                        hub.unsupported_modes(&setup.provider, setup.model.as_deref());
                    setup.mode = harnesses::fit_mode(setup.harness, &setup.mode, &unsupported);
                }
                return setup;
            }
        }
        let mut defaults = self.defaults(cx);
        if harnesses::get(defaults.harness).is_plan_mode(&defaults.mode) {
            let unsupported = self
                .hub
                .read(cx)
                .unsupported_modes(&defaults.provider, defaults.model.as_deref());
            defaults.mode = harnesses::default_mode_for(defaults.harness, &unsupported);
        }
        defaults
    }
    pub(in crate::workspace) fn edit_ticket(
        &mut self,
        project: &str,
        ticket: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_ticket_titled(project, ticket, String::new(), window, cx);
    }

    /// [`Self::edit_ticket`], a new one starting with `title`.
    pub(in crate::workspace) fn edit_ticket_titled(
        &mut self,
        project: &str,
        ticket: Option<String>,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(project) = self.project(project) else {
            return;
        };
        let editing = ticket.is_some();
        let ticket = ticket
            .and_then(|id| self.workflow.ticket(&id).cloned())
            .unwrap_or_else(|| {
                Ticket::new(project, title, String::new(), self.new_ticket_defaults(cx))
            });
        if ticket.deletion_pending
            || ticket.remote
            || !ticket.stage.is_unstarted()
            || self.workflow.ticket_operations.contains(&ticket.id)
        {
            return;
        }
        // An agent may edit the ticket while the dialog is open; saving must
        // not silently undo that.
        let opened = (
            ticket.title.clone(),
            ticket.prompt.clone(),
            ticket.attachments.clone(),
        );
        let view = cx.new(|cx| TicketDialog::new(ticket, editing, self.hub.clone(), window, cx));
        self._subscriptions.push(cx.subscribe_in(
            &view,
            window,
            move |this, view, saved: &Saved, window, cx| {
                if editing
                    && !this.workflow.tickets.iter().any(|t| {
                        t.id == saved.0.id
                            && !t.deletion_pending
                            && t.stage.is_unstarted()
                            && (&t.title, &t.prompt, &t.attachments)
                                == (&opened.0, &opened.1, &opened.2)
                    })
                {
                    window.push_notification("Ticket changed; reopen it before editing.", cx);
                    return;
                }
                let mut ticket = saved.0.clone();
                let mut before = Vec::new();
                // Its issue may have been created, or its flag changed, while
                // the dialog was open.
                if let Some(t) = this.workflow.ticket(&ticket.id) {
                    ticket.issue = t.issue.clone();
                    ticket.flagged = t.flagged;
                    before = t.attachments.clone();
                }
                if let Err(error) = ticket.save() {
                    crate::notices::report_failure(window, "save ticket", &error, cx);
                    return;
                }
                view.update(cx, |dialog, _| dialog.mark_saved(&ticket.attachments));
                // The files the user took out.
                kanban::attachments::remove_detached(&before, &ticket.attachments);
                if !editing {
                    this.settings.last_ticket = Some(ticket.setup.clone());
                    this.save_settings();
                }
                this.show_saved_ticket(ticket, window, cx);
                window.close_dialog(cx);
            },
        ));
        let title = if editing { "Edit ticket" } else { "New ticket" };
        TicketDialog::open(view, title, window, cx);
    }
    /// Puts `ticket`, just saved, on its board.
    fn show_saved_ticket(&mut self, ticket: Ticket, window: &mut Window, cx: &mut Context<Self>) {
        let project = ticket.project_id.clone();
        if let Some(t) = self.workflow.ticket_mut(&ticket.id) {
            *t = ticket;
        } else {
            self.workflow.tickets.push(ticket);
        }
        self.save_board_order(&project, None, window, cx);
        self.request_issue_sync(&project, cx);
        cx.notify();
    }

    /// Adds a ticket with only a title to `project`'s `stage`, Backlog or To
    /// Do. Returns its id, and why it stayed in the Backlog if it did; an
    /// error saving it is shown.
    pub(in crate::workspace) fn create_ticket(
        &mut self,
        project: &str,
        title: String,
        stage: Stage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(String, Option<String>)> {
        if let Some(error) = &self.workflow.workflow_error {
            window.push_notification(error.clone(), cx);
            return None;
        }
        let setup = self.new_ticket_defaults(cx);
        let ticket = Ticket::new(self.project(project)?, title, String::new(), setup);
        if let Err(error) = ticket.save() {
            crate::notices::report_failure(window, "save ticket", &error, cx);
            return None;
        }
        let id = ticket.id.clone();
        self.show_saved_ticket(ticket, window, cx);
        let blocked = (stage != Stage::Backlog)
            .then(|| self.try_transition(&id, stage, window, cx).err())
            .flatten();
        Some((id, blocked))
    }
    /// Gives To Do ticket `id` the agent, or harness and model, its card's
    /// picker chose.
    pub(in crate::workspace) fn set_ticket_agent(
        &mut self,
        id: &str,
        choice: AgentChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let working = self.workflow.ticket_operations.contains(id);
        let Some(mut ticket) = self.workflow.ticket(id).cloned() else {
            return;
        };
        if self.workflow.workflow_error.is_some() || !ticket_agent_editable(&ticket, working) {
            window.push_notification("Only idle To Do tickets can change their agent.", cx);
            return;
        }
        match choice {
            AgentChoice::Agent(Some(agent)) => {
                let Some(config) =
                    crate::agents::try_hub(cx).and_then(|hub| hub.read(cx).config(&agent).cloned())
                else {
                    return;
                };
                crate::agents::apply(&agent, &config, &mut ticket.setup);
            }
            AgentChoice::Agent(None) => ticket.setup.agent = None,
            AgentChoice::Custom(pick) => agent_picker::apply_custom(&mut ticket.setup, &pick),
        }
        let setup = &mut ticket.setup;
        let caps = self.hub.read(cx).effort_capabilities(
            setup.harness,
            &setup.provider,
            setup.model.as_deref(),
        );
        if setup
            .effort
            .as_deref()
            .is_some_and(|e| !caps.as_ref().is_some_and(|c| c.supports(e)))
        {
            setup.effort = None;
        }
        if let Err(error) = ticket.save() {
            crate::notices::report_failure(window, "save ticket", &error, cx);
            return;
        }
        if let Some(t) = self.workflow.ticket_mut(id) {
            *t = ticket;
        }
        cx.notify();
    }
    pub(in crate::workspace) fn settings_blocked(&self, project_id: &str) -> bool {
        self.settings_block_reason(project_id).is_some()
    }

    /// Why `project_id`'s repository settings can't change now, if anything.
    /// A local merge has its target, so the remote and merge target must
    /// stay. One that couldn't find a target needs them to change.
    pub(in crate::workspace) fn settings_block_reason(
        &self,
        project_id: &str,
    ) -> Option<&'static str> {
        if self.workflow.remote_changes.contains(project_id) {
            return Some(REMOTE_CHANGING);
        }
        let merging = self.workflow.tickets.iter().any(|t| {
            t.project_id == project_id
                && t.stage == Stage::Merge
                && !t.remote
                && (t.target.is_some()
                    || self.workflow.ticket_operations.contains(&t.id)
                    || self.workflow.merge_assisting.contains(&t.id))
        });
        merging.then_some(SETTINGS_BLOCKED)
    }

    /// Sets `project_id`'s remote and merge target; false, with a notification,
    /// when they can't change or aren't valid.
    pub(in crate::workspace) fn save_repository_settings(
        &mut self,
        project_id: &str,
        remote: &str,
        target: &str,
        pull_requests: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(reason) = self.settings_block_reason(project_id) {
            window.push_notification(reason, cx);
            return false;
        }
        self.apply_repository_settings(project_id, remote, target, pull_requests, window, cx)
    }

    /// [`Self::save_repository_settings`], whatever merges.
    fn apply_repository_settings(
        &mut self,
        project_id: &str,
        remote: &str,
        target: &str,
        pull_requests: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // An empty remote merges locally.
        let (remote, target) = (remote.trim(), target.trim());
        if remote.starts_with('-') || target.starts_with('-') {
            window.push_notification("Enter a valid remote and branch.", cx);
            return false;
        }
        let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) else {
            return false;
        };
        project.target_branch = (!target.is_empty()).then(|| target.to_owned());
        project.remote = remote.to_owned();
        project.pull_requests = pull_requests && !remote.is_empty();
        let sync_off = remote.is_empty() && project.sync_issues;
        self.save_projects();
        self.workflow.repositories.remove(project_id);
        if sync_off {
            self.set_issue_sync(project_id, false, cx);
        }
        cx.notify();
        true
    }

    /// Selects `remote` once its URL changed. Another repository merges into
    /// its own default, and its issues aren't the ones tickets link to: the
    /// links close and the issue sync turns off. Git's remote has changed
    /// already, so nothing blocks this.
    pub(in crate::workspace) fn remote_url_changed(
        &mut self,
        project_id: &str,
        remote: &str,
        repo_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(project) = self.project(project_id).cloned() else {
            return false;
        };
        let target = if repo_changed {
            ""
        } else {
            project.target_branch.as_deref().unwrap_or_default()
        };
        if !self.apply_repository_settings(
            project_id,
            remote,
            target,
            project.pull_requests,
            window,
            cx,
        ) {
            return false;
        }
        if repo_changed {
            if project.sync_issues {
                self.set_issue_sync(project_id, false, cx);
                window.push_notification(
                    "Issue sync turned off: the remote now points at another repository.",
                    cx,
                );
            }
            for ticket in self.workflow.tickets.iter_mut() {
                if ticket.project_id != project_id {
                    continue;
                }
                let Some(link) = ticket.issue.as_mut().filter(|l| !l.closed) else {
                    continue;
                };
                link.closed = true;
                if let Err(error) = ticket.save() {
                    tracing::warn!("Cannot save ticket's closed issue link: {error:#}");
                }
            }
        }
        cx.notify();
        true
    }

    /// What `project_id`'s settings dialog shows; `None` once it's removed.
    pub(in crate::workspace) fn project_settings_model(
        &mut self,
        project_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<crate::workspace::project_settings::ProjectSettingsModel> {
        let project = self.project(project_id)?.clone();
        Some(crate::workspace::project_settings::ProjectSettingsModel {
            repository: crate::workspace::project_settings::RepositoryRows {
                workspace: cx.entity().downgrade(),
                project: project.id.clone(),
                remote: project.remote.clone(),
                target: project.target_branch.clone(),
                pull_requests: project.pull_requests,
                branch: self.branch_label(&project, cx),
                local: self.repository_local(&project, cx),
                blocked: self.settings_block_reason(project_id).map(Into::into),
                branches: None,
            },
            sync: SyncPresentation {
                local: self.repository_local(&project, cx),
                ..self.workflow.issue_sync.status(&project)
            },
            icon: self.project_icon(project_id),
            name: project.name,
            path: project.path,
            worktree: project.worktree,
            allowed_tools: project.allowed_tools,
            global_allowed: self.global_allowed().len(),
        })
    }

    /// Opens the form for `project_id`'s worktree setup and teardown.
    pub(in crate::workspace) fn open_worktree_setup(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project(project_id).cloned() else {
            return;
        };
        let view = cx.new(|cx| {
            crate::worktree_setup_dialog::WorktreeSetupDialog::new(
                project.worktree.clone(),
                &project.path,
                window,
                cx,
            )
        });
        let project_id = project.id.clone();
        self._subscriptions.push(cx.subscribe_in(
            &view,
            window,
            move |this, _, saved: &crate::worktree_setup_dialog::Saved, window, cx| {
                this.save_worktree_settings(&project_id, saved.0.clone(), cx);
                window.close_dialog(cx);
            },
        ));
        crate::worktree_setup_dialog::WorktreeSetupDialog::open(view, window, cx);
    }

    /// Sets `project_id`'s worktree hooks; setups already running keep theirs.
    pub(in crate::workspace) fn save_worktree_settings(
        &mut self,
        project_id: &str,
        config: store::WorktreeConfig,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.projects.iter_mut().find(|p| p.id == project_id) else {
            return;
        };
        project.worktree = config;
        self.save_projects();
        cx.notify();
    }

    /// Where `project`'s tickets merge, looked up once in the background;
    /// `None` while it loads.
    fn repository(
        &mut self,
        project: &ProjectRecord,
        cx: &mut Context<Self>,
    ) -> Option<kanban::Destination> {
        if let Some(found) = self.workflow.repositories.get(&project.id) {
            return found.clone();
        }
        self.workflow.repositories.insert(project.id.clone(), None);
        Self::look_up_repository(project.clone(), cx);
        None
    }

    /// Looks up where `project`'s tickets merge, into its cache entry.
    fn look_up_repository(project: ProjectRecord, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (id, remote, target) = (
                project.id.clone(),
                project.remote.clone(),
                project.target_branch.clone(),
            );
            let found = cx
                .background_executor()
                .spawn(async move { kanban::destination(&project) })
                .await;
            this.update(cx, |this, cx| {
                // Settings saved since ask again.
                if this
                    .project(&id)
                    .is_some_and(|p| p.remote == remote && p.target_branch == target)
                    && let Some(entry) = this.workflow.repositories.get_mut(&id)
                    && entry.as_ref() != Some(&found)
                {
                    *entry = Some(found);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Looks up where `project_id`'s tickets merge again, for a remote added
    /// outside Girard; the board keeps what it knows meanwhile.
    pub(in crate::workspace) fn refresh_repository(
        &mut self,
        project_id: &str,
        cx: &mut Context<Self>,
    ) {
        if self.workflow.repositories.contains_key(project_id)
            && let Some(project) = self.project(project_id).cloned()
        {
            Self::look_up_repository(project, cx);
        }
    }

    /// The merge target `project` shows on its board: the configured one, else
    /// the remote default branch, or the Orchestrator's branch without a remote.
    pub(in crate::workspace) fn branch_label(
        &mut self,
        project: &ProjectRecord,
        cx: &mut Context<Self>,
    ) -> String {
        if let Some(branch) = &project.target_branch {
            return branch.clone();
        }
        self.repository(project, cx)
            .and_then(|found| found.branch)
            .unwrap_or_else(|| "default branch".into())
    }

    /// Whether `project`'s tickets merge into a local branch.
    pub(in crate::workspace) fn repository_local(
        &mut self,
        project: &ProjectRecord,
        cx: &mut Context<Self>,
    ) -> bool {
        project.remote.is_empty()
            || self
                .repository(project, cx)
                .is_some_and(|found| found.local)
    }
    pub(in crate::workspace) fn open_ticket(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = &self.workflow.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(ticket) = self.workflow.ticket(id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        if ticket.remote {
            self.open_remote_ticket(&ticket);
        } else if ticket.stage.is_unstarted() {
            self.edit_ticket(&ticket.project_id, Some(ticket.id), window, cx);
        } else if let Some(session) = self.ticket_session(&ticket, cx) {
            self.activate(session, window, cx);
        }
    }
    /// Shows the Kanban board of the active conversation's project, if it has one.
    pub(crate) fn open_active_kanban(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let Some(project) = self
            .active
            .as_ref()
            .and_then(|s| s.read(cx).record.project_id.clone())
            .filter(|id| self.project(id).is_some())
        else {
            return;
        };
        self.open_board(&project, cx);
    }
}
