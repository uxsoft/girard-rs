//! The chat that resolves conflicts syncing the global skills with their
//! Git remote. It works in the skills folder, belongs to no project and is
//! listed under Automations.

use super::*;
use crate::local_server::Sender;

impl Workspace {
    /// The skills sync chat, once one was started.
    pub(super) fn skills_sync_session(&self, cx: &App) -> Option<Entity<Session>> {
        self.sessions
            .iter()
            .find(|s| s.read(cx).record.is_skills_sync())
            .cloned()
    }

    /// Asks the skills sync chat, started if need be, to rebase the skills
    /// onto `origin/<branch>`. `requested` from Settings, it is shown too.
    pub(super) fn resolve_skills_conflict(
        &mut self,
        branch: &str,
        requested: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = match self.skills_sync_session(cx) {
            Some(session) => session,
            None => match self.create_skills_sync_session(window, cx) {
                Ok(session) => session,
                Err(error) => {
                    window.push_notification(
                        format!("Could not start the Skills sync chat: {error}"),
                        cx,
                    );
                    return;
                }
            },
        };
        let body = format!(
            "Girard couldn't sync the global skills in this folder: local commits and \
origin/{branch} changed the same files, and an automatic rebase hit conflicts. Run `git fetch \
origin` and `git rebase origin/{branch}`. Resolve each conflict so both sides' intent survives \
(each skill's SKILL.md and its supporting files), then `git rebase --continue` until the rebase is \
done and the working tree is clean. Then `git push origin {branch}`. Never force-push. Ask the \
user if a conflict is ambiguous."
        );
        if let Err(error) = self.deliver_peer_message(&session, Sender::Girard, &body, cx) {
            window.push_notification(
                format!("Could not ask the Skills sync chat to resolve conflicts: {error}"),
                cx,
            );
        }
        if requested {
            window.close_dialog(cx);
            self.activate(session, window, cx);
        }
    }

    fn create_skills_sync_session(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Entity<Session>, String> {
        let folder = ProjectRecord::new("Skills sync".into(), crate::skills::dir());
        let mut record = SessionRecord::new(&folder, self.defaults(cx));
        record.project_id = None;
        record.role = crate::store::SessionRole::SkillsSync;
        record.title = "Skills sync".into();
        store::save_session(&record).map_err(|e| format!("Cannot save the chat: {e:#}"))?;
        let session = cx.new(|cx| Session::new(record, cx));
        self._subscriptions
            .extend(Self::watch_session(&session, window, cx));
        self.sessions.insert(0, session.clone());
        Ok(session)
    }
}
