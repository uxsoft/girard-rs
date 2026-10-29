use super::*;
use crate::agent_picker::CustomPick;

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

    /// The last mode used with `harness`, or its default, among those the
    /// model accepts (it refuses `unsupported`).
    pub(super) fn mode_for(&self, harness: HarnessKind, unsupported: &[String]) -> String {
        let modes = harnesses::modes_for(harness, unsupported);
        self.settings
            .last_modes
            .get(&harness)
            .filter(|m| modes.iter().any(|x| &x.id == *m))
            .cloned()
            .unwrap_or_else(|| harnesses::default_mode_for(harness, unsupported))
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
        let unsupported = choice
            .as_ref()
            .map(|c| c.model.unsupported_modes.clone())
            .unwrap_or_default();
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
            agent: None,
            effort: None,
            harness,
            provider,
            model,
            mode: self.mode_for(harness, &unsupported),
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

    /// Switches `session` to `kind` with its preferred mode and model. A
    /// started session starts a new harness conversation.
    pub(super) fn set_session_harness(
        &mut self,
        session: &Entity<Session>,
        kind: HarnessKind,
        cx: &mut Context<Self>,
    ) {
        let (provider, model) = {
            let r = &session.read(cx).record;
            (r.setup.provider.clone(), r.setup.model.clone())
        };
        let choice =
            self.hub
                .read(cx)
                .default_choice(kind, Some(provider.as_str()), model.as_deref());
        let mode = self.mode_for(
            kind,
            choice
                .as_ref()
                .map_or(&[][..], |c| &c.model.unsupported_modes),
        );
        session.update(cx, |s, cx| {
            s.set_harness(kind, mode, cx);
            if let Some(c) = choice {
                s.set_model(c.provider_id, c.model.id, cx);
            }
        });
        self.revalidate_for_model(session, cx);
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
        self.revalidate_for_model(session, cx);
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

    /// Drops an effort or mode `session`'s model doesn't support.
    pub(super) fn revalidate_for_model(
        &mut self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) {
        let r = &session.read(cx).record;
        let hub = self.hub.read(cx);
        let caps =
            hub.effort_capabilities(r.setup.harness, &r.setup.provider, r.setup.model.as_deref());
        let unsupported = hub.unsupported_modes(&r.setup.provider, r.setup.model.as_deref());
        session.update(cx, |s, cx| {
            s.revalidate_effort(caps.as_ref(), cx);
            s.revalidate_mode(&unsupported, cx);
        });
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

    // MARK: Agents

    /// Picks agent `id` (or none) for the active session.
    pub(super) fn apply_agent(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if let Some(session) = self.active.clone() {
            self.set_session_agent(&session, id, cx);
        }
    }

    /// Picks a harness and model without an agent for the active session.
    /// The agent goes last, so a ticket using one takes the new model.
    pub(super) fn apply_custom(&mut self, pick: &CustomPick, cx: &mut Context<Self>) {
        let Some(session) = self.active.clone() else {
            return;
        };
        if session.read(cx).record.setup.harness != pick.harness {
            self.apply_harness(pick.harness, cx);
        }
        if let Some(model) = &pick.model {
            self.apply_model(
                ModelKey {
                    provider: pick.provider.clone().into(),
                    model: model.clone().into(),
                },
                cx,
            );
        }
        if session.read(cx).record.setup.agent.is_some() {
            self.set_session_agent(&session, None, cx);
        }
        self.sync_ticket_harness(&session, cx);
    }

    /// Whether `session` can have an agent: reviewers get no tools.
    pub(super) fn takes_agent(session: &Session) -> bool {
        session.record.review_of.is_none() && !session.read_only()
    }

    /// Gives `session` agent `id`'s harness, model and effort, and its
    /// limits. A started session taking an agent of another harness starts a
    /// new harness conversation.
    pub(super) fn set_session_agent(
        &mut self,
        session: &Entity<Session>,
        id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !Self::takes_agent(session.read(cx)) {
            return;
        }
        if let Some(id) = &id
            && !self.apply_agent_config(session, id, cx)
        {
            return;
        }
        session.update(cx, |s, cx| s.set_agent(id, cx));
        self.sync_ticket_setup(session, cx);
        self.sync_ticket_harness(session, cx);
        cx.notify();
    }

    /// Puts agent `id`'s harness, model and effort into `session`; false
    /// when the agent is missing.
    fn apply_agent_config(
        &mut self,
        session: &Entity<Session>,
        id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(config) =
            crate::agents::try_hub(cx).and_then(|hub| hub.read(cx).config(id).cloned())
        else {
            return false;
        };
        let r = &session.read(cx).record;
        let mut setup = r.setup.clone();
        crate::agents::apply(id, &config, &mut setup);
        if setup.harness != r.setup.harness {
            // The model's own modes are checked once it's set, below.
            let mode = self.mode_for(setup.harness, &[]);
            session.update(cx, |s, cx| s.set_harness(setup.harness, mode, cx));
        }
        session.update(cx, |s, cx| {
            s.set_model(setup.provider, config.model.clone(), cx);
            s.set_effort(setup.effort, cx);
        });
        self.revalidate_for_model(session, cx);
        true
    }

    /// Follows changes to agents: sessions using one get its new harness
    /// (a started one in a new harness conversation), model and effort, and
    /// running harnesses restart after their turn for its new limits.
    pub(super) fn sync_agents(&mut self, ids: &[String], cx: &mut Context<Self>) {
        for session in self.sessions.clone() {
            let s = session.read(cx);
            let Some(id) = s.record.setup.agent.clone() else {
                continue;
            };
            if !ids.contains(&id) || !Self::takes_agent(s) {
                continue;
            }
            self.apply_agent_config(&session, &id, cx);
            session.update(cx, |s, cx| {
                if s.has_process() {
                    s.configuration_changed(cx);
                }
            });
            self.sync_ticket_setup(&session, cx);
            self.sync_ticket_harness(&session, cx);
        }
        cx.notify();
    }

    /// Keeps a ticket's setup in step with its session's agent.
    fn sync_ticket_setup(&mut self, session: &Entity<Session>, cx: &App) {
        let r = &session.read(cx).record;
        let synced = |s: &AgentSetup| {
            (
                s.agent.clone(),
                s.provider.clone(),
                s.model.clone(),
                s.effort.clone(),
            )
        };
        if let Some(ticket) = self
            .workflow
            .tickets
            .iter_mut()
            .find(|t| t.session_id == r.id)
            && (ticket.setup.agent.is_some() || r.setup.agent.is_some())
            && synced(&ticket.setup) != synced(&r.setup)
        {
            (
                ticket.setup.agent,
                ticket.setup.provider,
                ticket.setup.model,
                ticket.setup.effort,
            ) = synced(&r.setup);
            if let Err(e) = ticket.save() {
                tracing::warn!("Could not save ticket agent: {e:#}");
            }
        }
    }

    /// Gives a ticket its session's new harness, provider and model, and a
    /// mode that harness knows, so its card and execution follow a switch.
    fn sync_ticket_harness(&mut self, session: &Entity<Session>, cx: &App) {
        let r = &session.read(cx).record;
        let Some(ticket) = self
            .workflow
            .tickets
            .iter_mut()
            .find(|t| t.session_id == r.id)
            .filter(|t| t.setup.harness != r.setup.harness)
        else {
            return;
        };
        let unsupported = self
            .hub
            .read(cx)
            .unsupported_modes(&r.setup.provider, r.setup.model.as_deref());
        if !harnesses::modes_for(r.setup.harness, &unsupported)
            .iter()
            .any(|m| m.id == ticket.setup.mode)
        {
            ticket.setup.mode = harnesses::default_mode_for(r.setup.harness, &unsupported);
        }
        ticket.setup.harness = r.setup.harness;
        ticket.setup.provider = r.setup.provider.clone();
        ticket.setup.model = r.setup.model.clone();
        if let Err(e) = ticket.save() {
            tracing::warn!("Could not save ticket harness: {e:#}");
        }
    }

    /// Use `mode` for the active session and as the default for new ones.
    pub(super) fn apply_mode(&mut self, mode: String, cx: &mut Context<Self>) {
        let harness = self.active_harness(cx);
        self.settings.last_modes.insert(harness, mode.clone());
        self.save_settings();
        if let Some(session) = self.active.clone() {
            session.update(cx, |s, cx| s.set_mode(mode, cx));
        }
        cx.notify();
    }
}
