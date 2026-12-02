//! Pushes to paired devices when a session needs the user
//! (docs/remote-control.md, "Push notifications"). The session's changes
//! go through [`remote::push::PushTracker`], so each card pushes once; the
//! hub seals the push for each device that takes it.
//!
//! Nothing is pushed while desktop notifications are off, about a session
//! in view in the focused window, or to a device that has the session open.

use remote_protocol::{push::PushBody, rpc::AttentionKind};

use super::*;
use crate::notifications::{self, Alert};
use crate::remote::{
    self, mapping,
    push::{Pending, Trigger},
};
use crate::store::ChatItem;

/// What one session's watch keeps for pushes.
pub(super) struct PushWatch {
    /// The session as it was when watched, remembered on the first change.
    seed: Option<(Status, Vec<Pending>)>,
    /// Whether its transcript was loaded when last seen.
    loaded: bool,
}

impl Workspace {
    pub(super) fn remote_push_watch(session: &Entity<Session>, cx: &App) -> PushWatch {
        let s = session.read(cx);
        PushWatch {
            seed: Some((s.status(), mapping::pending_cards(s))),
            loaded: s.record.items.is_loaded(),
        }
    }

    /// Pushes what `session`'s change is worth, if anything.
    pub(super) fn remote_push(
        &mut self,
        watch: &mut PushWatch,
        session: &Entity<Session>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let s = session.read(cx);
        let id = s.id().to_string();
        if let Some((status, pending)) = watch.seed.take() {
            self.remote.push.seed(&id, status, &pending);
        }
        let status = s.status();
        let pending = mapping::pending_cards(s);
        let loaded = s.record.items.is_loaded();
        // Reading a transcript back shows cards that waited all along.
        if loaded && !std::mem::replace(&mut watch.loaded, loaded) {
            self.remote.push.seed(&id, status, &pending);
            return;
        }
        let Some(trigger) = self.remote.push.observe(&id, status, &pending) else {
            return;
        };
        let hub = remote::hub(cx);
        if !hub.read(cx).wants_pushes() || !notifications::preference(cx).enabled {
            return;
        }
        let s = session.read(cx);
        if s.read_only() || s.record.skills_sync {
            return;
        }
        let in_view = self.active.as_ref() == Some(session) && self.settings.active_board.is_none();
        if in_view && window.is_window_active() {
            return;
        }
        let Some(body) = self.push_body(s, trigger) else {
            return;
        };
        let skip = self.remote_subscribers(&id);
        hub.update(cx, |hub, cx| hub.push(body, &skip, cx));
    }

    fn push_body(&self, s: &Session, trigger: Trigger) -> Option<PushBody> {
        let record = &s.record;
        let items = record.items.peek();
        let (kind, text) = match trigger {
            Trigger::Card(Pending { kind, ix, .. }) => {
                let text = match items.get(ix)? {
                    ChatItem::ReviewFindings { .. } => "Review findings are ready.".to_string(),
                    item => notifications::pending_request(std::iter::once(item)),
                };
                (kind, text)
            }
            Trigger::Error => {
                let (_, text) = notifications::message(Alert::Failed, "", &*items, s.error());
                let text = if text.is_empty() {
                    "The turn failed.".into()
                } else {
                    text
                };
                (AttentionKind::Error, text)
            }
            Trigger::Finished => {
                let (_, text) = notifications::message(Alert::Finished, "", &*items, None);
                (AttentionKind::Finished, text)
            }
        };
        let project = record
            .project_id
            .as_deref()
            .and_then(|id| self.project(id))
            .map(|p| p.name.clone())
            .unwrap_or_default();
        Some(PushBody {
            session_id: record.id.clone(),
            project,
            title: record.title.clone(),
            kind,
            text,
        })
    }
}
