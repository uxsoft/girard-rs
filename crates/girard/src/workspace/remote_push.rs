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
    push::{Pending, PushTracker, Trigger},
};
use crate::store::ChatItem;

/// What one session's watch keeps for pushes; it goes with the session.
pub(super) struct PushWatch {
    tracker: PushTracker,
    /// What the last look depended on: the transcript only needs reading
    /// again when it changed, not on every streamed word.
    mark: Option<Mark>,
    /// Whether review findings waited when the transcript was last seen
    /// unloaded: they did before Girard started, so don't push.
    old_review: Option<bool>,
}

#[derive(Clone, Copy, PartialEq)]
struct Mark {
    status: Status,
    flags: crate::transcript::DigestFlags,
    len: usize,
    loaded: bool,
}

impl Workspace {
    pub(super) fn remote_push_watch(session: &Entity<Session>, cx: &App) -> PushWatch {
        let s = session.read(cx);
        let items = &s.record.items;
        PushWatch {
            tracker: PushTracker::new(s.status(), &mapping::pending_cards(s)),
            mark: None,
            old_review: (!items.is_loaded()).then(|| items.flags().pending_review),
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
        let items = &s.record.items;
        let loaded = items.is_loaded();
        let mark = Mark {
            status: s.status(),
            flags: items.flags(),
            // An unloaded transcript has no length to read.
            len: if loaded { items.len() } else { 0 },
            loaded,
        };
        if watch.mark.replace(mark) == Some(mark) {
            return;
        }
        let pending = mapping::pending_cards(s);
        if !mark.loaded {
            watch.old_review = Some(mark.flags.pending_review);
        } else if let Some(old_review) = watch.old_review.take() {
            // Read back: other cards were cancelled when it was saved, so
            // only review findings can have waited all along.
            if old_review {
                let reviews: Vec<Pending> = pending
                    .iter()
                    .filter(|p| p.kind == AttentionKind::Review)
                    .cloned()
                    .collect();
                watch.tracker.remember(&reviews);
            }
        }
        let Some(trigger) = watch.tracker.observe(mark.status, &pending) else {
            return;
        };
        let hub = remote::hub(cx);
        if !hub.read(cx).wants_pushes() || !notifications::preference(cx).enabled {
            return;
        }
        let s = session.read(cx);
        if s.read_only() || s.record.is_skills_sync() {
            return;
        }
        let in_view =
            self.active.as_ref() == Some(session) && self.settings.ui.active_board.is_none();
        if in_view && window.is_window_active() {
            return;
        }
        let Some(body) = self.push_body(s, trigger) else {
            return;
        };
        let skip = self.remote_subscribers(&body.session_id);
        hub.update(cx, |hub, cx| hub.push(body, &skip, cx));
    }

    fn push_body(&self, s: &Session, trigger: Trigger) -> Option<PushBody> {
        let record = &s.record;
        let items = record.items.peek();
        let (kind, request_id, text) = match trigger {
            Trigger::Card(Pending { kind, ix, key }) => match items.get(ix)? {
                // Review findings have no request id to answer by.
                ChatItem::ReviewFindings { .. } => {
                    (kind, None, "Review findings are ready.".to_string())
                }
                item => (
                    kind,
                    Some(key),
                    notifications::pending_request(std::iter::once(item)),
                ),
            },
            Trigger::Error => {
                let (_, text) = notifications::message(Alert::Failed, "", &*items, s.error());
                let text = if text.is_empty() {
                    "The turn failed.".into()
                } else {
                    text
                };
                (AttentionKind::Error, None, text)
            }
            Trigger::Finished => {
                let (_, text) = notifications::message(Alert::Finished, "", &*items, None);
                (AttentionKind::Finished, None, text)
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
            request_id,
            text,
        })
    }
}
