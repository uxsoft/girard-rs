use super::*;

impl Workspace {
    pub(super) fn activate(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.active_board = None;
        self.settings.active_session = Some(session.read(cx).id().to_string());
        self.save_settings();
        self.switch_chat_search(Some(&session), cx);
        self.active = Some(session);
        self.fill_missing_model(cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    // MARK: Projects

    pub(super) fn save_projects(&self) {
        if let Err(err) = store::save_projects(&self.projects) {
            tracing::warn!("{err:#}");
        }
    }

    pub(super) fn project(&self, id: &str) -> Option<&ProjectRecord> {
        self.projects.iter().find(|p| p.id == id)
    }

    pub(super) fn project_sessions(&self, project_id: &str, cx: &App) -> Vec<Entity<Session>> {
        let mut sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| s.read(cx).record.project_id.as_deref() == Some(project_id))
            .cloned()
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.read(cx).record.updated_at));
        sessions
    }

    pub(super) fn new_project_from_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Create project".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                let name = store::folder_name(&dir);
                this.add_project(name, dir, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Adds a project for `path` (or reuses the one already there) and opens a
    /// new session in it.
    pub(super) fn add_project(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = match self.projects.iter_mut().find(|p| p.path == path) {
            Some(p) => {
                p.collapsed = false;
                p.id.clone()
            }
            None => {
                let p = ProjectRecord::new(name, path);
                let id = p.id.clone();
                self.projects.push(p);
                id
            }
        };
        self.save_projects();
        self.ensure_master(&id, window, cx);
        self.open_board(&id, cx);
    }

    pub(super) fn toggle_project(&mut self, project_id: &str, cx: &mut Context<Self>) {
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project_id) {
            p.collapsed = !p.collapsed;
            self.save_projects();
            cx.notify();
        }
    }

    pub(super) fn rename_project(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.project(&project_id).map(|p| p.name.clone()) else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        input.update(cx, |i, cx| i.focus(window, cx));
        let this = cx.entity().downgrade();
        let submit = {
            let input = input.clone();
            move |window: &mut Window, cx: &mut App| -> bool {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return false;
                }
                this.update(cx, |this, cx| {
                    if let Some(p) = this.projects.iter_mut().find(|p| p.id == project_id) {
                        p.name = name;
                        this.save_projects();
                        cx.notify();
                    }
                })
                .ok();
                window.close_dialog(cx);
                true
            }
        };
        let on_enter = submit.clone();
        let sub = cx.subscribe_in(
            &input,
            window,
            move |_, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    on_enter(window, cx);
                }
            },
        );
        self._subscriptions.push(sub);
        window.open_movable_dialog(cx, "Rename project", move |dialog, _, _| {
            let submit = submit.clone();
            dialog
                .w(crate::design::layout_px(420.))
                .child(Input::new(&input))
                .on_ok(move |_, window, cx| {
                    submit(window, cx);
                    // `submit` closes the dialog itself when the name is valid.
                    false
                })
        });
    }

    pub(super) fn remove_project(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.project(&project_id).map(|p| p.name.clone()) else {
            return;
        };
        let count = self.project_sessions(&project_id, cx).len();
        let this = cx.entity().downgrade();
        window.open_movable_alert_dialog(cx, format!("Remove “{name}”?"), move |alert, _, _| {
            let this = this.clone();
            let project_id = project_id.clone();
            alert
                .description(format!(
                    "Removes the project and its {count} session{} from Wisp. Files on disk are not touched.",
                    if count == 1 { "" } else { "s" }
                ))
                .ok_text("Remove")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| this.remove_project_now(&project_id, window, cx))
                        .ok();
                    true
                })
        });
    }

    pub(super) fn remove_project_now(
        &mut self,
        project_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workflow.tickets.iter().any(|t| {
            t.project_id == project_id
                && (self.workflow.ticket_operations.contains(&t.id)
                    || self.workflow.merge_assisting.contains(&t.id))
        }) {
            window.push_notification("Wait for project operations to finish.", cx);
            return;
        }
        for session in self.project_sessions(project_id, cx) {
            session.update(cx, |s, cx| s.stop(cx));
            let id = session.read(cx).id().to_string();
            let _ = store::delete_session(&id);
            self.forget_wakeups(&id, cx);
            self.sessions.retain(|s| s != &session);
            if self.active.as_ref() == Some(&session) {
                self.switch_chat_search(None, cx);
                self.active = None;
            }
        }
        for ticket in self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id)
        {
            let _ = crate::kanban::remove(&ticket.id);
        }
        self.workflow.tickets.retain(|t| t.project_id != project_id);
        self.workflow.board_views.remove(project_id);
        self.workflow.board_orders.remove(project_id);
        self.workflow
            .pending_board_moves
            .retain(|id, _| self.workflow.tickets.iter().any(|ticket| &ticket.id == id));
        self.workflow
            .background_tickets
            .retain(|id| self.workflow.tickets.iter().any(|ticket| &ticket.id == id));
        if self.settings.active_board.as_deref() == Some(project_id) {
            self.settings.active_board = None;
            self.save_settings();
        }
        self.forget_canvas_tabs(project_id, cx);
        self.projects.retain(|p| p.id != project_id);
        self.save_projects();
        cx.notify();
    }

    pub(super) fn open_clone_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.settings.clone_dir.clone().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("Repos")
        });
        let view = cx.new(|cx| CloneDialog::new(parent, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
            CloneDialogEvent::Done { name, path, parent } => {
                this.settings.clone_dir = Some(parent.clone());
                this.save_settings();
                window.close_dialog(cx);
                this.add_project(name.clone(), path.clone(), window, cx);
            }
        });
        self._subscriptions.push(sub);
        window.open_movable_dialog(cx, "Clone from GitHub", move |dialog, _, _| {
            dialog.w(crate::design::layout_px(600.)).child(view.clone())
        });
    }

    pub(super) fn delete_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_is_master(session.read(cx)) {
            window.push_notification("Master cannot be deleted", cx);
            return;
        }
        if let Some(ticket) = self
            .workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session.read(cx).id())
        {
            let id = ticket.id.clone();
            self.delete_ticket(&id, window, cx);
            return;
        }
        if !session.read(cx).deletion_idle() {
            window.push_notification(
                "Stop the agent and resolve pending input or queued messages before deleting",
                cx,
            );
            return;
        }
        let title = format!("Delete “{}”?", session.read(cx).record.title);
        let this = cx.entity().downgrade();
        window.open_movable_alert_dialog(cx, title, move |dialog, _, _| {
            let this = this.clone();
            let session = session.clone();
            dialog
                .description(
                    "Permanently deletes this session and its chat history. This cannot be undone.",
                )
                .ok_text("Delete")
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        this.delete_unlinked_session_now(session.clone(), window, cx)
                    })
                    .ok();
                    true
                })
        });
    }

    pub(super) fn delete_unlinked_session_now(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sessions.contains(&session) {
            return;
        }
        if self.session_is_master(session.read(cx))
            || !session.read(cx).deletion_idle()
            || self
                .workflow
                .tickets
                .iter()
                .any(|t| t.session_id == session.read(cx).id())
        {
            window.push_notification(
                "Session changed; reopen Delete to check its current state.",
                cx,
            );
            return;
        }
        session.update(cx, |s, cx| s.detach_for_deletion(cx));
        let (id, project_id) = {
            let r = &session.read(cx).record;
            (r.id.clone(), r.project_id.clone())
        };
        if let Err(error) = store::delete_session(&id) {
            session.update(cx, |s, cx| s.restore_after_delete_failure(cx));
            window.push_notification(format!("Could not delete session: {error:#}"), cx);
            return;
        }
        self.sessions.retain(|s| s != &session);
        self.forget_wakeups(&id, cx);
        self.forget_canvas_tabs(&format!("session:{id}"), cx);
        if self.settings.active_session.as_deref() == Some(&id) {
            self.settings.active_session = None;
        }
        if self.active.as_ref() == Some(&session) {
            self.switch_chat_search(None, cx);
            self.active = None;
            if let Some(project) = project_id.filter(|p| self.project(p).is_some()) {
                self.open_board(&project, cx);
            } else if let Some(next) = self.sessions.first().cloned() {
                self.activate(next, window, cx);
            }
        }
        self.save_settings();
        cx.notify();
    }
}
