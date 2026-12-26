use super::*;

impl Workspace {
    pub(super) fn activate(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_pane(MainPane::Session(session.clone()), cx);
        self.follow_session_into_tree(&session, cx);
        let id = session.read(cx).id().to_string();
        self.remember_target(self.session_target(&id));
        self.settings.ui.active_session = Some(id);
        self.save_settings();
        // Opened anywhere but a row below the top of the tree, its copy on
        // top is the one chosen; `activate_row` says otherwise.
        self.sidebar_below_pick = None;
        self.fill_missing_model(cx);
        self.refresh_active_usage(cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
        cx.notify();
    }

    // MARK: Projects

    pub(super) fn save_projects(&self) {
        if let Err(err) = store::save_projects(&self.projects) {
            tracing::warn!("{err:#}");
        }
    }

    // MARK: Saved permission rules

    /// The rules that let a session of project `project_id` run a tool
    /// without asking: the project's and every project's.
    pub(super) fn saved_allowed_for(&self, project_id: Option<&str>) -> HashSet<String> {
        let project = project_id
            .and_then(|id| self.project(id))
            .map(|p| &p.allowed_tools);
        self.settings
            .allowed_tools
            .iter()
            .chain(project.into_iter().flatten())
            .cloned()
            .collect()
    }

    /// The rules saved for every project.
    pub(crate) fn global_allowed(&self) -> &std::collections::BTreeSet<String> {
        &self.settings.allowed_tools
    }

    /// Hands `session` the rules saved for it.
    pub(super) fn push_saved_allowed(&self, session: &Entity<Session>, cx: &mut App) {
        let project = session.read(cx).record.project_id.clone();
        let keys = self.saved_allowed_for(project.as_deref());
        let known = project.is_some_and(|id| self.project(&id).is_some());
        session.update(cx, |s, cx| s.set_saved_allowed(keys, known, cx));
    }

    /// Hands every session the rules saved for it, after they changed.
    pub(super) fn push_saved_allowed_all(&self, cx: &mut App) {
        for session in &self.sessions {
            self.push_saved_allowed(session, cx);
        }
    }

    /// Saves `key` as always allowed in `session`'s project, or in every
    /// project, from a permission card.
    pub(super) fn save_allowed(
        &mut self,
        session: &Entity<Session>,
        key: &str,
        project: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = if project {
            let id = session.read(cx).record.project_id.clone();
            let Some(record) = id
                .as_deref()
                .and_then(|id| self.projects.iter_mut().find(|p| p.id == id))
            else {
                window.push_notification(
                    "Couldn't save the rule: its project was removed.".to_string(),
                    cx,
                );
                return;
            };
            if !record.allowed_tools.insert(key.to_string()) {
                return;
            }
            let saved = store::save_projects(&self.projects);
            if saved.is_err()
                && let Some(record) = id
                    .as_deref()
                    .and_then(|id| self.projects.iter_mut().find(|p| p.id == id))
            {
                record.allowed_tools.remove(key);
            }
            saved
        } else {
            if !self.settings.allowed_tools.insert(key.to_string()) {
                return;
            }
            let saved = store::save_settings(&self.settings);
            if saved.is_err() {
                self.settings.allowed_tools.remove(key);
            }
            saved
        };
        // Unsaved, the rule is kept nowhere: memory and disk agree.
        if let Err(err) = saved {
            window.push_notification(format!("Couldn't save that rule: {err:#}"), cx);
            return;
        }
        self.push_saved_allowed_all(cx);
        cx.notify();
    }

    /// Removes saved rule `key` from project `project_id`, or from every
    /// project's rules when `None`.
    pub(crate) fn remove_allowed(
        &mut self,
        project_id: Option<&str>,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = match project_id {
            Some(id) => {
                let Some(record) = self.projects.iter_mut().find(|p| p.id == id) else {
                    return;
                };
                if !record.allowed_tools.remove(key) {
                    return;
                }
                let saved = store::save_projects(&self.projects);
                if saved.is_err()
                    && let Some(record) = self.projects.iter_mut().find(|p| p.id == id)
                {
                    record.allowed_tools.insert(key.to_string());
                }
                saved
            }
            None => {
                if !self.settings.allowed_tools.remove(key) {
                    return;
                }
                let saved = store::save_settings(&self.settings);
                if saved.is_err() {
                    self.settings.allowed_tools.insert(key.to_string());
                }
                saved
            }
        };
        // Still on disk, the rule stays listed and in force: it would be
        // back at the next start.
        if let Err(err) = saved {
            window.push_notification(
                format!("Couldn't remove that rule, so it still applies: {err:#}"),
                cx,
            );
            return;
        }
        self.push_saved_allowed_all(cx);
        cx.notify();
    }

    pub(super) fn project(&self, id: &str) -> Option<&ProjectRecord> {
        self.projects.iter().find(|p| p.id == id)
    }

    /// The project's sessions, newest first, without its automations and
    /// code reviewers (the sidebar's `project_rows` nests those).
    pub(super) fn project_sessions(&self, project_id: &str, cx: &App) -> Vec<Entity<Session>> {
        let mut sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| {
                let r = &s.read(cx).record;
                r.project_id.as_deref() == Some(project_id)
                    && r.automation_id().is_none()
                    && r.review_of().is_none()
            })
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

    /// Adds a project for `path` (or reuses the one already there) and opens
    /// its board.
    pub(super) fn add_project(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.register_project(name, path, window, cx);
        self.open_board(&id, cx);
    }

    /// Adds a project for `path`, or finds the one already there, with its
    /// Orchestrator; what the window shows stays. Returns its id.
    pub(super) fn register_project(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let id = match self.projects.iter().find(|p| p.path == path) {
            Some(p) => p.id.clone(),
            None => {
                let p = ProjectRecord::new(name, path);
                let id = p.id.clone();
                self.projects.push(p);
                id
            }
        };
        self.save_projects();
        self.ensure_orchestrator(&id, window, cx);
        cx.notify();
        id
    }

    /// Turns the project's name in the sidebar into an input.
    pub(super) fn rename_project(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.project(&project_id).map(|p| p.name.clone()) else {
            return;
        };
        // The name to edit is in the project's row of the tree, which a rail
        // tile's menu asks for with the sidebar collapsed, and a search hides.
        self.end_sidebar_search(window, cx);
        if self.settings.ui.sidebar_collapsed {
            self.settings.ui.sidebar_collapsed = false;
        }
        self.save_settings();
        let input = cx.new(|cx| {
            crate::inline_name::InlineName::new(
                &name,
                0..name.len(),
                |name| !name.is_empty(),
                window,
                cx,
            )
        });
        let id = project_id.clone();
        let subscription = cx.subscribe(&input, move |this, _, event, cx| {
            if let crate::inline_name::InlineNameEvent::Commit { name, .. } = event
                && !name.is_empty()
                && let Some(p) = this.projects.iter_mut().find(|p| p.id == id)
                && p.name != *name
            {
                p.name = name.clone();
                this.save_projects();
            }
            this.renaming_project = None;
            cx.notify();
        });
        self.renaming_project = Some((project_id, input, subscription));
        cx.notify();
    }

    pub(super) fn remove_project(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((name, path)) = self
            .project(&project_id)
            .map(|p| (p.name.clone(), p.path.clone()))
        else {
            return;
        };
        let count = self.project_sessions(&project_id, cx).len();
        let automations = match self.project_automations(&project_id, cx).len() {
            0 => String::new(),
            1 => " and 1 automation".into(),
            n => format!(" and {n} automations"),
        };
        let worktrees: Vec<PathBuf> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id && !t.remote)
            .map(|t| t.worktree.clone())
            .collect();
        let files = match worktrees.is_empty() {
            true => display_path(&path),
            false => format!("{} and its ticket worktrees", display_path(&path)),
        };
        let trash = Rc::new(std::cell::Cell::new(false));
        let this = cx.entity().downgrade();
        let items = crate::confirm::Confirm::new(format!("Remove “{name}”?"), "Remove")
            .item(
                gpui_kit::assets::IconName::MessageSquare,
                format!(
                    "Its {}{automations}",
                    crate::text::count(count, "session", "sessions")
                ),
            )
            .item(gpui_kit::assets::IconName::HardDrive, files.clone())
            .option("Also move these files to the Trash", trash.clone())
            .open(window, cx, move |window, cx| {
                this.update(cx, |this, cx| {
                    this.remove_project_now(&project_id, trash.get(), window, cx)
                })
                .ok();
                true
            });
        // Say how much uncommitted work the files hold, once git knows.
        cx.spawn_in(window, async move |_, cx| {
            let changed = cx
                .background_executor()
                .spawn(async move {
                    std::iter::once(path)
                        .chain(worktrees.into_iter().filter(|w| w.exists()))
                        .filter_map(|folder| crate::kanban::uncommitted_files(&folder))
                        .reduce(|a, b| a + b)
                })
                .await;
            let Some(changed) = changed else { return };
            if let Some(item) = items.borrow_mut().get_mut(1) {
                item.1 = match changed {
                    0 => format!("{files}, with nothing uncommitted"),
                    1 => format!("{files}, with 1 uncommitted file"),
                    n => format!("{files}, with {n} uncommitted files"),
                };
            }
            cx.update(|window, _| window.refresh()).ok();
        })
        .detach();
    }

    /// Removes `project_id`; with `trash_files`, its folder and ticket
    /// worktrees go to the Trash too.
    pub(super) fn remove_project_now(
        &mut self,
        project_id: &str,
        trash_files: bool,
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
        let mut trashed = Vec::new();
        if trash_files {
            let Some(path) = self.project(project_id).map(|p| p.path.clone()) else {
                return;
            };
            let others: Vec<PathBuf> = self
                .projects
                .iter()
                .filter(|p| p.id != project_id)
                .map(|p| p.path.clone())
                .collect();
            if let Some(refusal) = trash_refusal(&path, &others) {
                window.push_notification(refusal, cx);
                return;
            }
            trashed.push(store::data_dir().join("worktrees").join(project_id));
            trashed.push(path);
        }
        // Its analytics stay, under its name.
        if let Err(error) = crate::archive::upsert(&self.project_archive_entries(project_id, cx)) {
            window.push_notification(
                format!("Cannot keep the project's usage, so it wasn't removed: {error:#}"),
                cx,
            );
            return;
        }
        for automation in self.project_automations(project_id, cx) {
            self.delete_automation_now(&automation, window, cx);
        }
        let mut failures = Vec::new();
        // Its reviewers too, which `project_sessions`
        // leaves out.
        let sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| removed_with_project(&s.read(cx).record, project_id))
            .cloned()
            .collect();
        for session in sessions {
            session.update(cx, |s, cx| s.stop(cx));
            let id = session.read(cx).id().to_string();
            if let Err(error) = store::delete_session(&id) {
                tracing::warn!("Deleting session {id}: {error:#}");
                failures.push(error);
            }
            self.forget_wakeups(&id, cx);
            self.end_computer_use(&id, crate::computer_use::EndReason::SessionClosed, cx);
            self.forget_draft(&id);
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
            if let Err(error) = crate::kanban::remove(&ticket.id) {
                tracing::warn!("Deleting ticket {}: {error:#}", ticket.id);
                failures.push(error);
            }
        }
        if let Some(error) = failures.first() {
            window.push_notification(
                format!("Some of the project's records couldn't be deleted: {error:#}"),
                cx,
            );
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
        if self.settings.ui.active_board.as_deref() == Some(project_id) {
            self.settings.ui.active_board = None;
        }
        self.settings.ui.project_last_session.remove(project_id);
        self.settings
            .ui
            .sidebar_unfolded
            .retain(|id| id != project_id);
        self.settings
            .ui
            .all_boards
            .collapsed
            .retain(|id| id != project_id);
        self.save_settings();
        self.forget_canvas_tabs(project_id, cx);
        self.projects.retain(|p| p.id != project_id);
        self.save_projects();
        // Sessions left of it can no longer save rules for it.
        self.push_saved_allowed_all(cx);
        self.project_icons.remove(project_id);
        let folder = store::project_dir(project_id);
        if folder.exists()
            && let Err(error) = std::fs::remove_dir_all(&folder)
        {
            tracing::warn!("Removing {}: {error}", folder.display());
        }
        if !trashed.is_empty() {
            trash_files_later(trashed, window, cx);
        }
        cx.notify();
    }

    /// The cached PNG of `project_id`'s icon, when it has one.
    pub(super) fn project_icon(&self, project_id: &str) -> Option<PathBuf> {
        self.project_icons.get(project_id).cloned()
    }

    /// Saves `change` to `project_id`'s icon.
    pub(super) fn set_project_icon(
        &mut self,
        project_id: &str,
        change: crate::agents::IconChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project(project_id).is_none() {
            return;
        }
        use crate::agents::icons;
        let folder = store::project_dir(project_id);
        if let Err(error) = icons::write_folder_icon(&folder, &change) {
            crate::notices::report_failure(window, "save the icon", &error, cx);
        }
        match icons::read_folder_icon(&folder) {
            (Some(icon), _) => {
                self.project_icons.insert(project_id.to_string(), icon);
            }
            (None, error) => {
                self.project_icons.remove(project_id);
                if let Some(error) = error {
                    crate::notices::report_failure(window, "show the icon", &error, cx);
                }
            }
        }
        cx.notify();
    }

    /// Asks for the folder `project_id`'s repository moved to and points the
    /// project there.
    pub(super) fn choose_project_folder(
        &mut self,
        project_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(dir) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.relocate_project(&project_id, dir, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// Why `project_id` can't move to `path`, if it can't, before its
    /// repository is looked at.
    pub(super) fn relocate_refusal(
        &self,
        project_id: &str,
        path: &std::path::Path,
        cx: &App,
    ) -> Option<&'static str> {
        if self
            .projects
            .iter()
            .any(|p| p.id != project_id && p.path == path)
        {
            return Some("Another project uses this folder.");
        }
        if !path.is_dir() {
            return Some("Choose a folder.");
        }
        let tickets = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id);
        let busy = self.sessions.iter().any(|s| {
            let s = s.read(cx);
            s.record.project_id.as_deref() == Some(project_id) && s.is_busy()
        }) || self.settings_blocked(project_id)
            || tickets.into_iter().any(|t| {
                self.workflow.ticket_operations.contains(&t.id)
                    || self.workflow.merge_assisting.contains(&t.id)
                    || self.setup_running(&t.id)
            });
        busy.then_some("Wait for the project's agents and ticket operations to finish.")
    }

    /// Points `project_id` at `path`, where its repository moved: checks
    /// the folder holds it, then moves the project's sessions along.
    pub(super) fn relocate_project(
        &mut self,
        project_id: &str,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project(project_id).is_none_or(|p| p.path == path) {
            return;
        }
        if let Some(refusal) = self.relocate_refusal(project_id, &path, cx) {
            window.push_notification(refusal, cx);
            return;
        }
        let tickets: Vec<_> = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id && !t.remote)
            .collect();
        let needs_git = tickets.iter().any(|t| t.prepared || t.base.is_some());
        let bases: Vec<String> = tickets.iter().filter_map(|t| t.base.clone()).collect();
        let project_id = project_id.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let checked = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { check_repository(&path, &bases, needs_git) }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Err(refusal) = checked {
                    window.push_notification(refusal, cx);
                    return;
                }
                // The project may have changed while git looked.
                if let Some(refusal) = this.relocate_refusal(&project_id, &path, cx) {
                    window.push_notification(refusal, cx);
                    return;
                }
                let Some((old, worktrees)) = this.apply_relocation(&project_id, path.clone(), cx)
                else {
                    return;
                };
                cx.spawn_in(window, async move |_, cx| {
                    let repaired = cx
                        .background_executor()
                        .spawn(async move {
                            crate::relocation::move_claude_conversations(&old, &path);
                            crate::relocation::repair_worktrees_in(&path, &worktrees)
                        })
                        .await;
                    if let Err(error) = repaired {
                        cx.update(|window, cx| {
                            window.push_notification(
                                format!("Could not repair the ticket worktrees: {error:#}"),
                                cx,
                            )
                        })
                        .ok();
                    }
                })
                .detach();
            })
            .ok();
        })
        .detach();
    }

    /// Moves `project_id` and the sessions in its folder to `path`; returns
    /// the old folder and the ticket worktrees git must find again.
    pub(super) fn apply_relocation(
        &mut self,
        project_id: &str,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Option<(PathBuf, Vec<PathBuf>)> {
        let project = self.projects.iter_mut().find(|p| p.id == project_id)?;
        let old = std::mem::replace(&mut project.path, path.clone());
        self.save_projects();
        for session in &self.sessions {
            session.update(cx, |s, cx| {
                if s.record.project_id.as_deref() != Some(project_id) {
                    return;
                }
                let Some(cwd) = crate::relocation::rebased(&s.record.cwd, &old, &path) else {
                    return;
                };
                s.record.cwd = cwd;
                // A process started in the old folder can't move; the next
                // message starts one in the new folder.
                if s.has_process() && !s.is_busy() {
                    s.stop(cx);
                }
                s.save();
                cx.notify();
            });
        }
        self.workflow.repositories.remove(project_id);
        let worktrees = self
            .workflow
            .tickets
            .iter()
            .filter(|t| t.project_id == project_id && !t.remote)
            .map(|t| t.worktree.clone())
            .collect();
        cx.notify();
        Some((old, worktrees))
    }

    /// Where new projects go: the folder last cloned or created into.
    pub(super) fn projects_dir(&self) -> PathBuf {
        self.settings.clone_dir.clone().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("Repos")
        })
    }

    pub(super) fn open_new_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.projects_dir();
        let view = cx.new(|cx| NewProjectDialog::new(parent, window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event, window, cx| match event {
            NewProjectEvent::Done(project) => {
                this.settings.clone_dir = Some(project.parent.clone());
                this.save_settings();
                window.close_dialog(cx);
                if let Some(warning) = &project.warning {
                    window.push_notification(warning.clone(), cx);
                }
                this.add_project(project.name.clone(), project.path.clone(), window, cx);
            }
        });
        self._subscriptions.push(sub);
        window.open_movable_dialog(cx, "New Project", move |dialog, _, _| {
            dialog
                .w(crate::design::layout_px(crate::new_project_dialog::WIDTH))
                .fit_child(view.clone())
        });
    }

    pub(super) fn open_clone_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = self.projects_dir();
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
            dialog
                .w(crate::design::layout_px(crate::clone_dialog::WIDTH))
                .fit_child(view.clone())
        });
    }

    pub(super) fn delete_session(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session_is_orchestrator(session.read(cx)) {
            window.push_notification("Orchestrator cannot be deleted", cx);
            return;
        }
        if self.review_ticket(&session.read(cx).record).is_some() {
            window.push_notification("A code review goes with its ticket.", cx);
            return;
        }
        if let Some(ticket) = self.workflow.ticket_of_session(session.read(cx).id()) {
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
        crate::confirm::Confirm::new(title, "Delete")
            .item(
                gpui_kit::assets::IconName::MessageSquare,
                "The session and its chat history",
            )
            .item(gpui_kit::assets::IconName::FileText, "Its agent CLI logs")
            .irreversible()
            .open(window, cx, move |window, cx| {
                this.update(cx, |this, cx| {
                    this.delete_unlinked_session_now(session.clone(), window, cx)
                })
                .ok();
                true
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
        if self.session_is_orchestrator(session.read(cx))
            || self.review_ticket(&session.read(cx).record).is_some()
            || !session.read(cx).deletion_idle()
            || self
                .workflow
                .ticket_of_session(session.read(cx).id())
                .is_some()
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
        // A code review left without its ticket was counted with the ticket.
        let entry = (session.read(cx).record.review_of().is_none())
            .then(|| self.session_archive_entry(&session, cx));
        if let Err(error) = crate::archive::upsert(entry.as_slice()) {
            session.update(cx, |s, cx| s.restore_after_delete_failure(cx));
            crate::notices::report_failure(window, "keep the session's usage", &error, cx);
            return;
        }
        if let Err(error) = store::delete_session(&id) {
            session.update(cx, |s, cx| s.restore_after_delete_failure(cx));
            crate::notices::report_failure(window, "delete session", &error, cx);
            return;
        }
        if self.forget_session(&session, &id, cx) {
            if let Some(project) = project_id.filter(|p| self.project(p).is_some()) {
                self.open_board(&project, cx);
            } else {
                self.open_after_deleting(None, window, cx);
            }
        }
        self.save_settings();
        cx.notify();
    }

    /// Drops a deleted session and what Girard keeps for it. Returns whether
    /// it was the active one, which leaves nothing active.
    pub(super) fn forget_session(
        &mut self,
        session: &Entity<Session>,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        self.sessions.retain(|s| s != session);
        self.forget_wakeups(id, cx);
        self.end_computer_use(id, crate::computer_use::EndReason::SessionClosed, cx);
        self.forget_draft(id);
        self.forget_canvas_tabs(&format!("session:{id}"), cx);
        if self.settings.ui.active_session.as_deref() == Some(id) {
            self.settings.ui.active_session = None;
        }
        let active = self.active.as_ref() == Some(session);
        if active {
            self.switch_chat_search(None, cx);
            self.active = None;
        }
        active
    }

    /// Asks to replace the project's Orchestrator with a new one, for when it
    /// no longer works. A busy Orchestrator is stopped.
    pub(super) fn reset_orchestrator(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = session.read(cx);
        if !self.session_is_orchestrator(s) {
            return;
        }
        let Some(project) = s.record.project_id.clone() else {
            return;
        };
        if self.other_merge_running(&project, None) {
            window.push_notification(
                "Wait for the project's merges to finish before resetting the Orchestrator",
                cx,
            );
            return;
        }
        use gpui_kit::assets::IconName;
        let mut confirm = crate::confirm::Confirm::new("Reset the Orchestrator?", "Reset")
            .item(IconName::MessageSquare, "Its chat history")
            .item(
                IconName::Bot,
                "Its agent conversation and settings; the new one uses your defaults",
            );
        if !s.deletion_idle() {
            confirm = confirm.item(IconName::Square, "Its running turn and queued messages");
        }
        let this = cx.entity().downgrade();
        confirm.irreversible().open(window, cx, move |window, cx| {
            this.update(cx, |this, cx| {
                this.reset_orchestrator_now(session.clone(), window, cx)
            })
            .ok();
            true
        });
    }

    /// Deletes the Orchestrator `session` and gives its project a new one.
    pub(super) fn reset_orchestrator_now(
        &mut self,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = session.read(cx).record.project_id.clone();
        let Some(project) = project.filter(|p| {
            self.sessions.contains(&session)
                && self.session_is_orchestrator(session.read(cx))
                && !self.other_merge_running(p, None)
        }) else {
            window.push_notification(
                "Orchestrator changed; reopen Reset to check its current state.",
                cx,
            );
            return;
        };
        session.update(cx, |s, cx| s.detach_for_deletion(cx));
        let id = session.read(cx).id().to_string();
        let entry = self.session_archive_entry(&session, cx);
        if let Err(error) = crate::archive::upsert(&[entry]) {
            session.update(cx, |s, cx| s.restore_after_delete_failure(cx));
            window.push_notification(
                format!("Cannot keep the Orchestrator's usage: {error:#}"),
                cx,
            );
            return;
        }
        // The old one goes first, so a restart never finds two.
        if let Err(error) = store::delete_session(&id) {
            session.update(cx, |s, cx| s.restore_after_delete_failure(cx));
            crate::notices::report_failure(window, "reset the Orchestrator", &error, cx);
            return;
        }
        let active = self.forget_session(&session, &id, cx);
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == project) {
            p.orchestrator_session_id = None;
        }
        let fresh = self.ensure_orchestrator(&project, window, cx);
        if active {
            match fresh {
                Some(fresh) => self.activate(fresh, window, cx),
                None => self.open_board(&project, cx),
            }
        }
        self.save_settings();
        cx.notify();
    }
}

/// Whether removing `project_id` deletes the session of `record`: any of
/// the project's, reviewers included, but its automations', which go with
/// their automation.
fn removed_with_project(record: &SessionRecord, project_id: &str) -> bool {
    record.project_id.as_deref() == Some(project_id) && record.automation_id().is_none()
}

/// Moves those of `paths` that exist to the Trash in the background, and
/// says which couldn't go.
fn trash_files_later(paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Workspace>) {
    cx.spawn_in(window, async move |_, cx| {
        let failures: Vec<_> = cx
            .background_executor()
            .spawn(async move {
                paths
                    .into_iter()
                    .filter(|path| path.exists())
                    .filter_map(|path| {
                        crate::canvas::files::trash(&path)
                            .err()
                            .map(|error| (path, error))
                    })
                    .collect()
            })
            .await;
        cx.update(|window, cx| {
            for (path, error) in failures {
                window.push_notification(
                    format!(
                        "Couldn't move “{}” to the Trash: {error}",
                        display_path(&path)
                    ),
                    cx,
                );
            }
        })
        .ok();
    })
    .detach();
}

/// Why a project's folder at `path` can't go to the Trash with it, if it
/// can't: it holds the home folder, Girard's data or `others`' folders, or
/// lies inside one of them.
pub(super) fn trash_refusal(path: &std::path::Path, others: &[PathBuf]) -> Option<&'static str> {
    let canonical = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let path = canonical(path);
    if path.parent().is_none()
        || dirs::home_dir().is_some_and(|home| canonical(&home).starts_with(&path))
    {
        return Some("Girard won't move your home folder to the Trash.");
    }
    let data = canonical(&store::data_dir());
    if path.starts_with(&data) || data.starts_with(&path) {
        return Some("This folder holds Girard's data.");
    }
    if others
        .iter()
        .map(|other| canonical(other))
        .any(|other| other.starts_with(&path) || path.starts_with(&other))
    {
        return Some("Another project lives in this folder.");
    }
    None
}

/// Whether `path` holds the repository a project's tickets were made in:
/// its top folder, with each of their `bases`. Any folder will do when
/// `needs_git` is false: the project has no tickets in git yet.
pub(super) fn check_repository(
    path: &std::path::Path,
    bases: &[String],
    needs_git: bool,
) -> Result<(), &'static str> {
    if !needs_git {
        return Ok(());
    }
    let top = crate::git::git_stdout(path, &["rev-parse", "--show-toplevel"])
        .map_err(|_| "This folder isn't a git repository.")?;
    let top = PathBuf::from(String::from_utf8_lossy(&top).trim());
    if top.canonicalize().ok() != path.canonicalize().ok() {
        return Err("Choose the repository's top folder.");
    }
    for base in bases {
        if crate::git::git(path, &["cat-file", "-e", &format!("{base}^{{commit}}")]).is_err() {
            return Err("This folder holds a different repository.");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{check_repository, removed_with_project, trash_refusal};
    use crate::store::{AgentSetup, ProjectRecord, SessionRecord};
    use std::path::Path;

    #[::core::prelude::v1::test]
    fn removing_a_project_deletes_its_reviewers() {
        let project = ProjectRecord::new("P".into(), "/r/p".into());
        let other = ProjectRecord::new("O".into(), "/r/o".into());
        let session = SessionRecord::new(&project, AgentSetup::default());
        assert!(removed_with_project(&session, &project.id));
        let mut reviewer = SessionRecord::new(&project, AgentSetup::default());
        reviewer.role = crate::store::SessionRole::Reviewer {
            ticket: "ticket".into(),
            done: false,
        };
        assert!(removed_with_project(&reviewer, &project.id));
        let mut automation = SessionRecord::new(&project, AgentSetup::default());
        automation.role = crate::store::SessionRole::Automation("a".into());
        assert!(!removed_with_project(&automation, &project.id));
        let elsewhere = SessionRecord::new(&other, AgentSetup::default());
        assert!(!removed_with_project(&elsewhere, &project.id));
    }

    fn git(path: &Path, args: &[&str]) -> String {
        let out = crate::git::git_stdout(path, args).unwrap();
        String::from_utf8(out).unwrap().trim().to_string()
    }

    /// A repository with one commit; returns the commit.
    fn repository(path: &Path) -> String {
        std::fs::create_dir_all(path).unwrap();
        git(path, &["init", "-q", "-b", "main"]);
        git(path, &["config", "user.email", "t@example.com"]);
        git(path, &["config", "user.name", "T"]);
        git(path, &["config", "commit.gpgsign", "false"]);
        std::fs::write(path.join("a"), path.display().to_string()).unwrap();
        git(path, &["add", "."]);
        git(path, &["commit", "-q", "-m", "init"]);
        git(path, &["rev-parse", "HEAD"])
    }

    #[::core::prelude::v1::test]
    fn relocation_needs_the_same_repository() {
        let temp = tempfile::tempdir().unwrap();
        let (moved, other) = (temp.path().join("moved"), temp.path().join("other"));
        let base = repository(&moved);
        repository(&other);
        let plain = temp.path().join("plain");
        std::fs::create_dir_all(moved.join("src")).unwrap();
        std::fs::create_dir_all(&plain).unwrap();

        assert_eq!(check_repository(&plain, &[], false), Ok(()));
        assert_eq!(
            check_repository(&moved, std::slice::from_ref(&base), true),
            Ok(())
        );
        assert_eq!(check_repository(&moved, &[], true), Ok(()));
        assert_eq!(
            check_repository(&plain, &[], true),
            Err("This folder isn't a git repository.")
        );
        assert_eq!(
            check_repository(&moved.join("src"), &[], true),
            Err("Choose the repository's top folder.")
        );
        assert_eq!(
            check_repository(&other, &[base], true),
            Err("This folder holds a different repository.")
        );
    }

    #[::core::prelude::v1::test]
    fn trashing_spares_other_folders() {
        let temp = tempfile::tempdir().unwrap();
        let (project, other) = (temp.path().join("project"), temp.path().join("other"));
        std::fs::create_dir_all(project.join("nested")).unwrap();
        std::fs::create_dir_all(&other).unwrap();

        assert_eq!(trash_refusal(&project, std::slice::from_ref(&other)), None);
        let lives = Some("Another project lives in this folder.");
        assert_eq!(trash_refusal(&project, &[project.join("nested")]), lives);
        assert_eq!(
            trash_refusal(&project.join("nested"), std::slice::from_ref(&project)),
            lives
        );
        assert_eq!(
            trash_refusal(&project, std::slice::from_ref(&project)),
            lives
        );
        let home = Some("Girard won't move your home folder to the Trash.");
        assert_eq!(trash_refusal(Path::new("/"), &[]), home);
        if let Some(dir) = dirs::home_dir() {
            assert_eq!(trash_refusal(&dir, &[]), home);
        }
        assert_eq!(
            trash_refusal(&crate::store::data_dir().join("projects"), &[]),
            Some("This folder holds Girard's data.")
        );
    }
}
