use super::*;

impl Workspace {
    /// Stops the sessions using provider `id`, which was signed out of.
    pub(super) fn provider_disconnected(&mut self, id: &str, cx: &mut Context<Self>) {
        for s in &self.sessions {
            if s.read(cx).record.setup.provider == id && s.read(cx).has_process() {
                s.update(cx, |s, cx| s.stop(cx));
            }
        }
    }

    // MARK: Harness, model, mode

    /// The harness of the active session, or the one new sessions get.
    pub(super) fn active_harness(&self, cx: &App) -> HarnessKind {
        match &self.active {
            Some(s) => s.read(cx).record.setup.harness,
            None => self.default_harness(cx),
        }
    }

    pub(super) fn default_harness(&self, cx: &App) -> HarnessKind {
        let hub = self.hub.read(cx);
        let ready = |h: HarnessKind| harnesses::binary(h).is_some() && hub.harness_usable(h);
        self.settings
            .last_harness
            .filter(|&h| ready(h))
            .or_else(|| HarnessKind::ALL.into_iter().find(|&h| ready(h)))
            .or(self.settings.last_harness)
            .unwrap_or_default()
    }

    /// The last mode used with `harness`, or its default.
    pub(super) fn mode_for(&self, harness: HarnessKind) -> String {
        let h = harnesses::get(harness);
        self.settings
            .last_modes
            .get(&harness)
            .filter(|m| h.modes().iter().any(|x| &x.id == *m))
            .cloned()
            .unwrap_or_else(|| h.default_mode())
    }

    /// Harness, model and mode for a new session: the last ones used, when
    /// still available.
    pub(super) fn defaults(&self, cx: &App) -> AgentSetup {
        let harness = self.default_harness(cx);
        let choice = self.hub.read(cx).default_choice(
            harness,
            self.settings.last_provider.as_deref(),
            self.settings.last_model.as_deref(),
        );
        let (provider, model) = match choice {
            Some(c) => (c.provider_id, Some(c.model.id)),
            None => (
                self.settings
                    .last_provider
                    .clone()
                    .unwrap_or_else(|| providers::COPILOT_ID.into()),
                None,
            ),
        };
        AgentSetup {
            effort: None,
            harness,
            provider,
            model,
            mode: self.mode_for(harness),
        }
    }

    /// Gives the active session a model once a provider for it is connected.
    pub(super) fn fill_missing_model(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        let (harness, provider, missing) = {
            let r = &session.read(cx).record;
            (
                r.setup.harness,
                r.setup.provider.clone(),
                r.setup.model.is_none(),
            )
        };
        if !missing {
            return;
        }
        let choice = self.hub.read(cx).default_choice(
            harness,
            Some(provider.as_str()).or(self.settings.last_provider.as_deref()),
            self.settings.last_model.as_deref(),
        );
        if let Some(c) = choice {
            session.update(cx, |s, cx| s.set_model(c.provider_id, c.model.id, cx));
        }
    }

    /// Use `kind` for the active session and as the default for new ones.
    pub(super) fn apply_harness(&mut self, kind: HarnessKind, cx: &mut Context<Self>) {
        self.settings.last_harness = Some(kind);
        self.save_settings();
        if let Some(session) = self.active.clone() {
            self.set_session_harness(&session, kind, cx);
        }
        cx.notify();
    }

    /// Switches `session` to `kind` with its preferred mode and model. Only
    /// sessions that haven't started, and assistants, can switch.
    pub(super) fn set_session_harness(
        &mut self,
        session: &Entity<Session>,
        kind: HarnessKind,
        cx: &mut Context<Self>,
    ) {
        let (locked, provider, model) = {
            let r = &session.read(cx).record;
            (
                r.started() && r.assistant_id.is_none(),
                r.setup.provider.clone(),
                r.setup.model.clone(),
            )
        };
        if !locked {
            let mode = self.mode_for(kind);
            let choice =
                self.hub
                    .read(cx)
                    .default_choice(kind, Some(provider.as_str()), model.as_deref());
            session.update(cx, |s, cx| {
                s.set_harness(kind, mode, cx);
                if let Some(c) = choice {
                    s.set_model(c.provider_id, c.model.id, cx);
                }
            });
        }
        self.revalidate_effort_of(session, cx);
        self.remember_assistant_defaults(session, cx);
        cx.notify();
    }

    /// Use `key` for the active session and as the default for new ones.
    pub(super) fn apply_model(&mut self, key: ModelKey, cx: &mut Context<Self>) {
        self.settings.last_provider = Some(key.provider.to_string());
        self.settings.last_model = Some(key.model.to_string());
        self.save_settings();
        if let Some(session) = self.active.clone() {
            self.set_session_model(&session, key, cx);
        }
        cx.notify();
    }

    /// Uses `key` for `session`.
    pub(super) fn set_session_model(
        &mut self,
        session: &Entity<Session>,
        key: ModelKey,
        cx: &mut Context<Self>,
    ) {
        let (provider, model) = (key.provider.to_string(), key.model.to_string());
        session.update(cx, |s, cx| s.set_model(provider, model, cx));
        self.revalidate_effort_of(session, cx);
        self.remember_assistant_defaults(session, cx);
        cx.notify();
    }

    pub(super) fn sync_ticket_effort(&mut self, session: &Entity<Session>, cx: &App) {
        let r = &session.read(cx).record;
        if let Some(ticket) = self
            .workflow
            .tickets
            .iter_mut()
            .find(|t| t.session_id == r.id)
            && ticket.setup.effort != r.setup.effort
        {
            ticket.setup.effort = r.setup.effort.clone();
            if let Err(e) = ticket.save() {
                tracing::warn!("Could not save ticket effort: {e:#}");
            }
        }
    }

    pub(super) fn revalidate_efforts(&mut self, cx: &mut Context<Self>) {
        for session in self.sessions.clone() {
            let r = &session.read(cx).record;
            if r.setup.effort.is_none() || !self.hub.read(cx).provider_connected(&r.setup.provider)
            {
                continue;
            }
            let caps = self.hub.read(cx).effort_capabilities(
                r.setup.harness,
                &r.setup.provider,
                r.setup.model.as_deref(),
            );
            // Missing discovery data can be transient; validate known capabilities only.
            if let Some(caps) = caps {
                session.update(cx, |s, cx| s.revalidate_effort(Some(&caps), cx));
            }
        }
    }

    pub(super) fn revalidate_effort_of(
        &mut self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) {
        let r = &session.read(cx).record;
        let caps = self.hub.read(cx).effort_capabilities(
            r.setup.harness,
            &r.setup.provider,
            r.setup.model.as_deref(),
        );
        session.update(cx, |s, cx| s.revalidate_effort(caps.as_ref(), cx));
    }

    pub(super) fn apply_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        if let Some(session) = self.active.clone() {
            let r = &session.read(cx).record;
            let caps = self.hub.read(cx).effort_capabilities(
                r.setup.harness,
                &r.setup.provider,
                r.setup.model.as_deref(),
            );
            if effort
                .as_deref()
                .is_some_and(|e| !caps.as_ref().is_some_and(|c| c.supports(e)))
            {
                return;
            }
            session.update(cx, |s, cx| s.set_effort(effort, cx));
            self.sync_ticket_effort(&session, cx);
        }
    }

    /// Use `mode` for the active session and as the default for new ones.
    pub(super) fn apply_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        let harness = self.active_harness(cx);
        self.settings.last_modes.insert(harness, mode.clone());
        self.save_settings();
        if let Some(session) = self.active.clone() {
            session.update(cx, |s, cx| s.set_mode(mode, cx));
            self.remember_assistant_defaults(&session, cx);
        }
        cx.notify();
    }
}
