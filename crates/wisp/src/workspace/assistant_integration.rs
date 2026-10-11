use super::*;

impl Workspace {
    pub(super) fn mark_assistant_busy(
        &mut self,
        session: &Entity<Session>,
        busy: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = session.read(cx).record.assistant_id.clone() {
            self.assistants
                .update(cx, |h, cx| h.set_busy(&id, busy, cx));
        }
    }

    pub(super) fn remember_assistant_defaults(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.active {
            let r = &session.read(cx).record;
            if let Some(id) = &r.assistant_id {
                self.pending_assistant_defaults.insert(
                    id.clone(),
                    SessionDefaults {
                        effort: None,
                        harness: r.harness,
                        provider: r.provider.clone(),
                        model: r.model.clone(),
                        mode: r.mode.clone(),
                    },
                );
            }
        }
    }

    pub(super) fn flush_assistant_defaults(&mut self, cx: &mut Context<Self>) {
        let updates = self
            .pending_assistant_defaults
            .iter()
            .filter_map(|(id, defaults)| {
                let assistant = self.assistants.read(cx).entry_for(id)?;
                if assistant.busy || assistant.syncing {
                    return None;
                }
                let mut config = assistant.snapshot.as_ref()?.config.clone();
                config.harness = defaults.harness;
                config.provider = Some(defaults.provider.clone());
                config.model = defaults.model.clone();
                config.mode = Some(defaults.mode.clone());
                let original =
                    std::fs::read_to_string(assistant.record.path.join("assistant.json")).ok()?;
                Some((id.clone(), config, original))
            })
            .collect::<Vec<_>>();
        for (id, config, original) in updates {
            self.pending_assistant_defaults.remove(&id);
            let Ok(text) = serde_json::to_string_pretty(&config) else {
                continue;
            };
            let task = self.assistants.update(cx, |h, cx| {
                h.save_file(&id, "assistant.json".into(), text, Some(original), cx)
            });
            cx.spawn(async move |_, _| {
                if let Err(e) = task.await {
                    tracing::error!("Cannot save assistant defaults: {e:#}");
                }
            })
            .detach();
        }
    }

    pub(super) fn refresh_assistants(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_assistant_defaults(cx);
        let updates: Vec<_> = self
            .assistants
            .read(cx)
            .entries
            .iter()
            .filter_map(|e| {
                e.snapshot.as_ref().map(|s| {
                    (
                        e.record.clone(),
                        s.clone(),
                        e.syncing,
                        e.busy,
                        e.mcp.read(cx).revision(),
                    )
                })
            })
            .collect();
        for (assistant, snapshot, syncing, busy, mcp_revision) in updates {
            let revision = (
                snapshot.revision,
                mcp_revision,
                self.mcp.read(cx).revision(),
            );
            let Some(session) = self
                .sessions
                .iter()
                .find(|s| s.read(cx).id() == assistant.session_id)
                .cloned()
            else {
                continue;
            };
            if !syncing && !busy && self.assistant_revisions.get(&assistant.id) != Some(&revision) {
                self.assistant_revisions
                    .insert(assistant.id.clone(), revision);
                session.update(cx, |s, cx| {
                    let config = &snapshot.config;
                    if s.record.harness != config.harness {
                        // Different CLIs cannot share a harness conversation ID.
                        s.stop(cx);
                        s.record.harness_session_id = None;
                        s.record.harness = config.harness;
                        s.record.mode = harnesses::get(config.harness).default_mode();
                    }
                    if let Some(provider) = &config.provider {
                        s.record.provider = provider.clone();
                    }
                    if let Some(model) = &config.model {
                        s.record.model = Some(model.clone());
                    }
                    if let Some(mode) = &config.mode {
                        s.record.mode = mode.clone();
                    }
                    s.record.title = config.name.clone();
                    s.configuration_changed(cx);
                    s.save();
                });
            }
            if !syncing
                && !busy
                && session.read(cx).can_continue_queue()
                && let Ok(ctx) = self.spawn_context(&session, cx)
            {
                self.mark_assistant_busy(&session, true, cx);
                session.update(cx, |s, cx| s.send_queued(&ctx, cx));
                self.mark_assistant_busy(&session, session.read(cx).is_busy(), cx);
            }
        }
        let _ = window;
    }

    /// Restarts running project sessions (after their turn, if busy) when
    /// the global MCP servers change, as `refresh_assistants` does for
    /// assistants. Sessions without a process pick the change up on start.
    pub(super) fn refresh_project_mcp(&mut self, cx: &mut Context<Self>) {
        let revision = self.mcp.read(cx).revision();
        if revision == self.mcp_revision {
            return;
        }
        self.mcp_revision = revision;
        for session in &self.sessions {
            let s = session.read(cx);
            if s.record.assistant_id.is_none() && s.has_process() {
                session.update(cx, |s, cx| s.configuration_changed(cx));
            }
        }
    }

    pub(super) fn open_assistant_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = assistants::checkouts_dir();
        let view = cx.new(|cx| CloneDialog::for_assistant(parent, window, cx));
        self._subscriptions.push(
            cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                let CloneDialogEvent::Done { name, path, .. } = event;
                window.close_dialog(cx);
                this.add_assistant(name.clone(), path.clone(), window, cx);
            }),
        );
        window.open_movable_dialog(
            cx,
            "New assistant · choose a repository",
            move |d, _, _| d.w(crate::design::layout_px(600.)).child(view.clone()),
        );
    }

    pub(super) fn add_assistant(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .assistants
            .read(cx)
            .entries
            .iter()
            .find(|a| a.record.path == path)
            .map(|a| a.record.session_id.clone())
        {
            if let Some(s) = self
                .sessions
                .iter()
                .find(|s| s.read(cx).id() == id)
                .cloned()
            {
                self.activate(s, window, cx);
            }
            return;
        }
        let defaults = self.defaults(cx);
        let config = AssistantConfig {
            name,
            harness: defaults.harness,
            provider: Some(defaults.provider.clone()),
            model: defaults.model.clone(),
            mode: Some(defaults.mode.clone()),
        };
        cx.spawn_in(window, async move |this, cx| {
            let folder = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { assistants::initialize(&folder, &config) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let snapshot = match result {
                    Ok(s) => s,
                    Err(e) => {
                        window.push_notification(format!("Cannot create assistant: {e:#}"), cx);
                        return;
                    }
                };
                let existing = assistants::load_registry()
                    .into_iter()
                    .find(|a| a.path == path);
                let id = existing
                    .as_ref()
                    .map(|a| a.id.clone())
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                let record = existing
                    .as_ref()
                    .and_then(|a| {
                        store::load_sessions()
                            .into_iter()
                            .find(|s| s.id == a.session_id)
                    })
                    .unwrap_or_else(|| {
                        let project =
                            ProjectRecord::new(snapshot.config.name.clone(), path.clone());
                        let mut r = SessionRecord::new(&project, defaults);
                        r.project_id = None;
                        r.assistant_id = Some(id.clone());
                        r.title = snapshot.config.name.clone();
                        r
                    });
                let assistant = AssistantRecord {
                    id,
                    path,
                    session_id: record.id.clone(),
                    removed: false,
                };
                if let Err(e) = store::save_session(&record) {
                    window.push_notification(format!("Cannot save assistant chat: {e:#}"), cx);
                    return;
                }
                if let Err(e) = this.assistants.update(cx, |h, cx| h.add(assistant, cx)) {
                    window.push_notification(format!("Cannot register assistant: {e:#}"), cx);
                    return;
                }
                let session = cx.new(|cx| Session::new(record, cx));
                this._subscriptions
                    .extend(Self::watch_session(&session, window, cx));
                this.sessions.insert(0, session.clone());
                this.activate(session, window, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn open_assistant_settings(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // AssistantSettings::new requires a registered assistant.
        if self.assistants.read(cx).entry_for(&id).is_none() {
            window.push_notification("This assistant no longer exists.", cx);
            return;
        }
        let view = cx.new(|cx| {
            AssistantSettings::new(
                self.assistants.clone(),
                self.mcp.clone(),
                self.wakeups.clone(),
                id.clone(),
                window,
                cx,
            )
        });
        self._subscriptions.push(cx.subscribe_in(
            &view,
            window,
            move |this, view, event: &AssistantSettingsEvent, window, cx| {
                let session_id = this
                    .assistants
                    .read(cx)
                    .entry_for(&id)
                    .map(|a| a.record.session_id.clone());
                let session = session_id.and_then(|sid| {
                    this.sessions
                        .iter()
                        .find(|s| s.read(cx).id() == sid)
                        .cloned()
                });
                match event {
                    AssistantSettingsEvent::GenerateIcon(prompt) => {
                        let sent = match session {
                            Some(s) => this.send_on_behalf(
                                crate::assistant_settings::icon_request(prompt),
                                &s,
                                cx,
                            ),
                            None => Err("This assistant's chat isn't loaded.".into()),
                        };
                        if let Err(message) = sent {
                            view.update(cx, |v, cx| v.icon_failed(message, cx));
                        }
                    }
                    AssistantSettingsEvent::CancelWakeup(wakeup) => {
                        this.cancel_wakeup(wakeup, true, cx);
                    }
                    AssistantSettingsEvent::Remove => {
                        if let Some(s) = session {
                            s.update(cx, |s, cx| s.stop(cx));
                            if let Err(e) = this.assistants.update(cx, |h, cx| h.remove(&id, cx)) {
                                window.push_notification(
                                    format!("Cannot remove assistant: {e:#}"),
                                    cx,
                                );
                                return;
                            }
                            window.close_dialog(cx);
                            let session_id = s.read(cx).id().to_string();
                            this.forget_wakeups(&session_id, cx);
                            this.sessions.retain(|candidate| candidate != &s);
                            this.forget_canvas_tabs(&format!("assistant:{id}"), cx);
                            if this.active.as_ref() == Some(&s) {
                                this.active = None;
                                this.settings.active_session = None;
                                if let Some(next) = this.sessions.first().cloned() {
                                    this.activate(next, window, cx);
                                } else {
                                    this.save_settings();
                                }
                            }
                        }
                    }
                }
                cx.notify();
            },
        ));
        window.open_movable_dialog(cx, "Assistant settings", move |d, _, _| {
            d.w(crate::design::layout_px(760.)).child(view.clone())
        });
    }
}
