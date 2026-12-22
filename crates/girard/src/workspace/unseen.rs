//! Conversations that finished while you looked elsewhere.

use super::*;
use crate::design::px;

impl Workspace {
    /// Whether `session` finishing unseen is worth listing: not a code
    /// review, the Home brief or the skills sync, which report elsewhere.
    fn lists_finished(&self, session: &Session) -> bool {
        let r = &session.record;
        let brief = r.automation_id().is_some()
            && r.automation_id() == self.settings.home.automation_id.as_deref();
        r.review_of().is_none() && !r.is_skills_sync() && !brief && !session.read_only()
    }

    /// Notes that `session`'s turn finished, unless you see it.
    pub(super) fn turn_finished_unseen(
        &self,
        session: &Entity<Session>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.being_watched(session, window) && self.lists_finished(session.read(cx)) {
            session.update(cx, |s, cx| s.set_unseen(true, cx));
        }
    }

    /// The conversation in view in the focused window is seen.
    pub(super) fn see_active(&self, window: &Window, cx: &mut Context<Self>) {
        if let Some(session) = self.active.clone()
            && session.read(cx).record.unseen
            && self.being_watched(&session, window)
        {
            session.update(cx, |s, cx| s.set_unseen(false, cx));
        }
    }

    pub(super) fn mark_seen(&self, sessions: &[Entity<Session>], cx: &mut Context<Self>) {
        for session in sessions {
            session.update(cx, |s, cx| s.set_unseen(false, cx));
        }
    }

    /// Goes to the next conversation that needs you, then the next one that
    /// finished unseen, around from the one in view.
    pub(crate) fn next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting: Vec<_> = self
            .needing_you(cx)
            .into_iter()
            .chain(self.finished_unseen(cx))
            .collect();
        let current = self
            .active
            .as_ref()
            .filter(|active| self.being_watched(active, window))
            .and_then(|active| waiting.iter().position(|s| s == active));
        let next = match current {
            Some(ix) => waiting.get((ix + 1) % waiting.len()),
            None => waiting.first(),
        };
        match next.filter(|next| current.is_none() || self.active.as_ref() != Some(*next)) {
            Some(next) => self.activate(next.clone(), window, cx),
            None => window.push_notification("Nothing else waits for you.", cx),
        }
    }

    /// What finished unseen, newest first.
    fn finished_unseen(&self, cx: &App) -> Vec<Entity<Session>> {
        let mut sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| sidebar::finished_unseen(s.read(cx)))
            .cloned()
            .collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.read(cx).record.updated_at));
        sessions
    }
}

/// The mark in place of a row's icon while it finished unseen.
pub(super) fn finished_mark(cx: &App) -> Icon {
    Icon::new(Lucide::Check)
        .size(px(design::ROW_ICON))
        .flex_shrink_0()
        .text_color(cx.theme().success)
}
