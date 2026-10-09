use super::*;

impl Workspace {
    pub(in crate::workspace) fn prepare_migrated_tickets(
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

    pub(in crate::workspace) fn ensure_master(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project(project_id).cloned() else {
            return;
        };
        if project.master_session_id.is_some() {
            return;
        }
        let mut record = SessionRecord::new(&project, self.defaults(cx));
        record.project_master = true;
        record.title = "Master".into();
        if let Err(error) = store::save_session(&record) {
            window.push_notification(format!("Cannot save Master: {error:#}"), cx);
            return;
        }
        let id = record.id.clone();
        let session = cx.new(|cx| Session::new(record, cx));
        self._subscriptions
            .extend(Self::watch_session(&session, window, cx));
        self.sessions.push(session);
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
            p.master_session_id = Some(id);
        }
        self.save_projects();
    }
    pub(in crate::workspace) fn open_board(&mut self, project_id: &str, cx: &mut Context<Self>) {
        self.settings.active_board = Some(project_id.to_string());
        self.active = None;
        self.save_settings();
        cx.notify();
    }
    pub(in crate::workspace) fn ticket_session(
        &self,
        ticket: &Ticket,
        cx: &App,
    ) -> Option<Entity<Session>> {
        self.sessions
            .iter()
            .find(|s| s.read(cx).id() == ticket.session_id)
            .cloned()
    }
    /// The settings a new ticket starts with: those of the last ticket created
    /// while still available, else the workspace defaults; never plan mode
    /// since planning always starts there anyway.
    pub(in crate::workspace) fn new_ticket_defaults(&self, cx: &App) -> SessionDefaults {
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
                let mode = if h.modes().iter().any(|m| m.id == last.mode)
                    && Some(last.mode.clone()) != h.plan_mode()
                {
                    last.mode.clone()
                } else {
                    h.default_mode()
                };
                let caps = hub.effort_capabilities(last.harness, &provider, model.as_deref());
                let effort = last
                    .effort
                    .clone()
                    .filter(|e| caps.as_ref().is_some_and(|c| c.supports(e)));
                return SessionDefaults {
                    effort,
                    harness: last.harness,
                    provider,
                    model,
                    mode,
                };
            }
        }
        let mut defaults = self.defaults(cx);
        if Some(defaults.mode.clone()) == harnesses::get(defaults.harness).plan_mode() {
            defaults.mode = harnesses::get(defaults.harness).default_mode();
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
        if let Some(error) = &self.workflow.workflow_error {
            window.push_notification(error.clone(), cx);
            return;
        }
        let Some(project) = self.project(project) else {
            return;
        };
        let editing = ticket.is_some();
        let ticket = ticket
            .and_then(|id| self.workflow.tickets.iter().find(|t| t.id == id).cloned())
            .unwrap_or_else(|| {
                Ticket::new(
                    project,
                    String::new(),
                    String::new(),
                    self.new_ticket_defaults(cx),
                )
            });
        if ticket.deletion_pending
            || ticket.stage != Stage::Todo
            || self.workflow.ticket_operations.contains(&ticket.id)
        {
            return;
        }
        // An agent may edit the ticket while the dialog is open; saving must
        // not silently undo that.
        let opened = (ticket.title.clone(), ticket.prompt.clone());
        let view = cx.new(|cx| TicketDialog::new(ticket, editing, self.hub.clone(), window, cx));
        self._subscriptions.push(cx.subscribe_in(
            &view,
            window,
            move |this, _, saved: &Saved, window, cx| {
                if editing
                    && !this.workflow.tickets.iter().any(|t| {
                        t.id == saved.0.id
                            && !t.deletion_pending
                            && t.stage == Stage::Todo
                            && (&t.title, &t.prompt) == (&opened.0, &opened.1)
                    })
                {
                    window.push_notification("Ticket changed; reopen it before editing.", cx);
                    return;
                }
                if let Err(error) = saved.0.save() {
                    window.push_notification(format!("Could not save ticket: {error:#}"), cx);
                    return;
                }
                if !editing {
                    this.settings.last_ticket = Some(saved.0.defaults().into());
                    this.save_settings();
                }
                if let Some(t) = this
                    .workflow
                    .tickets
                    .iter_mut()
                    .find(|t| t.id == saved.0.id)
                {
                    *t = saved.0.clone();
                } else {
                    this.workflow.tickets.push(saved.0.clone());
                }
                this.save_board_order(&saved.0.project_id, None, window, cx);
                window.close_dialog(cx);
                cx.notify();
            },
        ));
        let title = if editing { "Edit ticket" } else { "New ticket" };
        window.open_movable_dialog(cx, title, move |dialog, _, _| {
            let submit = view.clone();
            dialog
                .w(crate::design::layout_px(640.))
                .child(view.clone())
                // Enter confirms the dialog; save instead of just closing it.
                // The `Saved` subscription closes it once the ticket is stored.
                .on_ok(move |_, window, cx| {
                    submit.update(cx, |dialog, cx| dialog.submit(window, cx));
                    false
                })
        });
    }
    pub(in crate::workspace) fn repository_settings(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.project(&project_id) else {
            return;
        };
        if self
            .workflow
            .tickets
            .iter()
            .any(|t| t.project_id == project_id && t.stage == Stage::Merge)
        {
            window.push_notification(
                "Finish the active merge before changing repository settings.",
                cx,
            );
            return;
        }
        let branch = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(project.target_branch.clone().unwrap_or_default())
                .placeholder("Remote default branch")
        });
        let remote = cx.new(|cx| InputState::new(window, cx).default_value(project.remote.clone()));
        let weak = cx.entity().downgrade();
        window.open_movable_dialog(cx, "Repository settings", move |dialog, _, _| {
            let branch = branch.clone();
            let remote = remote.clone();
            let weak = weak.clone();
            let id = project_id.clone();
            dialog
                .w(crate::design::layout_px(440.))
                .child(
                    v_flex()
                        .gap_2()
                        .child("Remote")
                        .child(Input::new(&remote))
                        .child("Merge target (blank uses remote default)")
                        .child(Input::new(&branch)),
                )
                .on_ok(move |_, window, cx| {
                    let target = branch.read(cx).value().trim().to_string();
                    let remote = remote.read(cx).value().trim().to_string();
                    if remote.is_empty() || remote.starts_with('-') || target.starts_with('-') {
                        window.push_notification("Enter a valid remote and branch.", cx);
                        return false;
                    }
                    weak.update(cx, |this, cx| {
                        if let Some(p) = this.projects.iter_mut().find(|p| p.id == id) {
                            p.target_branch = (!target.is_empty()).then_some(target.clone());
                            p.remote = remote.clone();
                        }
                        this.save_projects();
                        cx.notify();
                    })
                    .ok();
                    true
                })
        });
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
        let Some(ticket) = self.workflow.tickets.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        if ticket.deletion_pending || self.deletion_running(&ticket.project_id) {
            return;
        }
        if ticket.stage == Stage::Todo {
            self.edit_ticket(&ticket.project_id, Some(ticket.id), window, cx);
        } else if let Some(session) = self.ticket_session(&ticket, cx) {
            self.activate(session, window, cx);
        }
    }
    pub(crate) fn new_ticket(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self
            .settings
            .active_board
            .clone()
            .filter(|id| self.project(id).is_some())
        else {
            return;
        };
        if window.has_active_dialog(cx) {
            return;
        }
        self.edit_ticket(&project, None, window, cx);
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
