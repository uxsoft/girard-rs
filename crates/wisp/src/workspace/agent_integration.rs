use super::*;

impl Workspace {
    pub(super) fn mark_agent_busy(
        &mut self,
        session: &Entity<Session>,
        busy: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = session.read(cx).record.agent_id.clone() {
            self.agents.update(cx, |h, cx| h.set_busy(&id, busy, cx));
        }
    }

    pub(super) fn remember_agent_defaults(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.active {
            let r = &session.read(cx).record;
            if let Some(id) = &r.agent_id {
                self.pending_agent_defaults.insert(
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

    pub(super) fn flush_agent_defaults(&mut self, cx: &mut Context<Self>) {
        let updates = self
            .pending_agent_defaults
            .iter()
            .filter_map(|(id, defaults)| {
                let agent = self.agents.read(cx).entry_for(id)?;
                if agent.busy || agent.syncing {
                    return None;
                }
                let mut config = agent.snapshot.as_ref()?.config.clone();
                config.harness = defaults.harness;
                config.provider = Some(defaults.provider.clone());
                config.model = defaults.model.clone();
                config.mode = Some(defaults.mode.clone());
                let original =
                    std::fs::read_to_string(agent.record.path.join("agent.json")).ok()?;
                Some((id.clone(), config, original))
            })
            .collect::<Vec<_>>();
        for (id, config, original) in updates {
            self.pending_agent_defaults.remove(&id);
            let Ok(text) = serde_json::to_string_pretty(&config) else {
                continue;
            };
            let task = self.agents.update(cx, |h, cx| {
                h.save_file(&id, "agent.json".into(), text, Some(original), cx)
            });
            cx.spawn(async move |_, _| {
                if let Err(e) = task.await {
                    tracing::error!("Cannot save agent defaults: {e:#}");
                }
            })
            .detach();
        }
    }

    pub(super) fn refresh_agents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flush_agent_defaults(cx);
        let updates: Vec<_> = self
            .agents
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
        for (agent, snapshot, syncing, busy, mcp_revision) in updates {
            let revision = (
                snapshot.revision,
                mcp_revision,
                self.mcp.read(cx).revision(),
            );
            let Some(session) = self
                .sessions
                .iter()
                .find(|s| s.read(cx).id() == agent.session_id)
                .cloned()
            else {
                continue;
            };
            if !syncing && !busy && self.agent_revisions.get(&agent.id) != Some(&revision) {
                self.agent_revisions.insert(agent.id.clone(), revision);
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
                self.mark_agent_busy(&session, true, cx);
                session.update(cx, |s, cx| s.send_queued(&ctx, cx));
                self.mark_agent_busy(&session, session.read(cx).is_busy(), cx);
            }
        }
        let _ = window;
    }

    pub(super) fn open_agent_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = store::data_dir().join("agents");
        let view = cx.new(|cx| CloneDialog::for_agent(parent, window, cx));
        self._subscriptions.push(
            cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                let CloneDialogEvent::Done { name, path, .. } = event;
                window.close_dialog(cx);
                this.add_agent(name.clone(), path.clone(), window, cx);
            }),
        );
        window.open_dialog(cx, move |d, _, _| {
            d.title("New agent · choose a repository")
                .w(crate::design::layout_px(600.))
                .child(view.clone())
        });
    }

    pub(super) fn add_agent(
        &mut self,
        name: String,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self
            .agents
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
        let config = AgentConfig {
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
                .spawn(async move { agents::initialize(&folder, &config) })
                .await;
            this.update_in(cx, |this, window, cx| {
                let snapshot = match result {
                    Ok(s) => s,
                    Err(e) => {
                        window.push_notification(format!("Cannot create agent: {e:#}"), cx);
                        return;
                    }
                };
                let existing = agents::load_registry().into_iter().find(|a| a.path == path);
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
                        r.agent_id = Some(id.clone());
                        r.title = snapshot.config.name.clone();
                        r
                    });
                let agent = AgentRecord {
                    id,
                    path,
                    session_id: record.id.clone(),
                    removed: false,
                };
                if let Err(e) = store::save_session(&record) {
                    window.push_notification(format!("Cannot save agent chat: {e:#}"), cx);
                    return;
                }
                if let Err(e) = this.agents.update(cx, |h, cx| h.add(agent, cx)) {
                    window.push_notification(format!("Cannot register agent: {e:#}"), cx);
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

    pub(super) fn open_agent_settings(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // AgentSettings::new requires a registered agent.
        if self.agents.read(cx).entry_for(&id).is_none() {
            window.push_notification("This agent no longer exists.", cx);
            return;
        }
        let view = cx.new(|cx| {
            AgentSettings::new(
                self.agents.clone(),
                self.mcp.clone(),
                id.clone(),
                window,
                cx,
            )
        });
        self._subscriptions.push(cx.subscribe_in(&view, window, move |this, _, event: &AgentSettingsEvent, window, cx| {
            let session_id = this.agents.read(cx).entry_for(&id).map(|a| a.record.session_id.clone());
            let session = session_id.and_then(|sid| this.sessions.iter().find(|s| s.read(cx).id() == sid).cloned());
            match event {
                AgentSettingsEvent::GenerateIcon(prompt) => {
                    if let Some(s) = session {
                        this.activate(s.clone(), window, cx);
                        let request = format!("Generate or replace my icon.svg with a self-contained SVG icon based on this description: {prompt}. Use a square viewBox and vector paths/shapes. Do not use external resources or embedded images. Write icon.svg in this repository.");
                        this.send_text(request, &s, window, cx);
                    }
                }
                AgentSettingsEvent::Remove => {
                    if let Some(s) = session {
                        s.update(cx, |s, cx| s.stop(cx));
                        if let Err(e) = this.agents.update(cx, |h, cx| h.remove(&id, cx)) { window.push_notification(format!("Cannot remove agent: {e:#}"), cx); return; }
                        this.sessions.retain(|candidate| candidate != &s);
                        this.forget_canvas_tabs(&format!("agent:{id}"));
                        if this.active.as_ref() == Some(&s) {
                            this.active = None;
                            this.settings.active_session = None;
                            if let Some(next) = this.sessions.first().cloned() { this.activate(next, window, cx); }
                            else { this.save_settings(); }
                        }
                    }
                }
            }
            cx.notify();
        }));
        window.open_dialog(cx, move |d, _, _| {
            d.title("Agent settings")
                .w(crate::design::layout_px(760.))
                .child(view.clone())
        });
    }
}
