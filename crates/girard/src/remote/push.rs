//! When a session's change is worth a push to paired devices
//! (docs/remote-control.md, "Push notifications"): a card the user hasn't
//! been pushed about yet, a turn that failed, or a turn that finished. Each
//! card pushes once, however often the session changes while it waits.

use std::collections::{HashMap, HashSet};

use remote_protocol::rpc::AttentionKind;

use crate::notifications::{self, Alert};
use crate::session::Status;

/// A card waiting for the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    /// Its request id, or `review:<row>` for review findings, which have
    /// none.
    pub key: String,
    pub kind: AttentionKind,
    /// Its transcript row.
    pub ix: usize,
}

/// What to push about.
#[derive(Clone, Debug, PartialEq)]
pub enum Trigger {
    /// A card nobody was pushed about yet; the newest such.
    Card(Pending),
    /// The turn ended in an error.
    Error,
    /// The turn finished.
    Finished,
}

struct Tracked {
    status: Status,
    /// The cards pending when last seen: each was pushed about, or was
    /// already waiting when Girard started.
    cards: HashSet<String>,
}

#[derive(Default)]
pub struct PushTracker {
    sessions: HashMap<String, Tracked>,
}

impl PushTracker {
    /// Remembers a session as it is, without pushing: one restored with a
    /// card already waiting doesn't push when Girard starts.
    pub fn seed(&mut self, id: &str, status: Status, pending: &[Pending]) {
        self.sessions.insert(
            id.to_string(),
            Tracked {
                status,
                cards: pending.iter().map(|p| p.key.clone()).collect(),
            },
        );
    }

    /// What the session's latest state is worth pushing about, if anything.
    pub fn observe(&mut self, id: &str, status: Status, pending: &[Pending]) -> Option<Trigger> {
        let tracked = self.sessions.entry(id.to_string()).or_insert(Tracked {
            status,
            cards: HashSet::new(),
        });
        let previous = std::mem::replace(&mut tracked.status, status);
        let new = pending
            .iter()
            .rev()
            .find(|p| !tracked.cards.contains(&p.key))
            .cloned();
        // Answered cards are forgotten, so only those still waiting count.
        tracked.cards = pending.iter().map(|p| p.key.clone()).collect();
        if let Some(card) = new {
            return Some(Trigger::Card(card));
        }
        match notifications::alert(previous, status) {
            Some(Alert::Failed) => Some(Trigger::Error),
            Some(Alert::Finished) => Some(Trigger::Finished),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AttentionKind, Pending, PushTracker, Status, Trigger};

    fn card(key: &str, kind: AttentionKind, ix: usize) -> Pending {
        Pending {
            key: key.into(),
            kind,
            ix,
        }
    }

    fn permission(key: &str, ix: usize) -> Pending {
        card(key, AttentionKind::Permission, ix)
    }

    #[test]
    fn each_new_card_pushes_once() {
        let mut t = PushTracker::default();
        t.seed("s", Status::Working, &[]);
        let first = permission("r1", 3);
        assert_eq!(
            t.observe("s", Status::NeedsInput, std::slice::from_ref(&first)),
            Some(Trigger::Card(first.clone()))
        );
        // The session changes again while the same card waits.
        assert_eq!(
            t.observe("s", Status::NeedsInput, std::slice::from_ref(&first)),
            None
        );
        // A second card while the first still waits.
        let second = card("r2", AttentionKind::Question, 5);
        assert_eq!(
            t.observe("s", Status::NeedsInput, &[first.clone(), second.clone()]),
            Some(Trigger::Card(second.clone()))
        );
        // Answering the newer one doesn't push about the older again.
        assert_eq!(
            t.observe("s", Status::NeedsInput, std::slice::from_ref(&first)),
            None
        );
        // Answered, then asked again with a new id.
        assert_eq!(t.observe("s", Status::Working, &[]), None);
        let again = permission("r3", 8);
        assert_eq!(
            t.observe("s", Status::NeedsInput, std::slice::from_ref(&again)),
            Some(Trigger::Card(again))
        );
    }

    #[test]
    fn a_card_wins_over_the_status_it_brings() {
        let mut t = PushTracker::default();
        t.seed("s", Status::Working, &[]);
        let plan = card("p", AttentionKind::Plan, 1);
        assert_eq!(
            t.observe("s", Status::NeedsInput, std::slice::from_ref(&plan)),
            Some(Trigger::Card(plan))
        );
    }

    #[test]
    fn finished_and_failed_turns_push_on_the_transition() {
        let mut t = PushTracker::default();
        t.seed("s", Status::Idle, &[]);
        assert_eq!(t.observe("s", Status::Idle, &[]), None);
        assert_eq!(t.observe("s", Status::Working, &[]), None);
        assert_eq!(t.observe("s", Status::Idle, &[]), Some(Trigger::Finished));
        assert_eq!(t.observe("s", Status::Working, &[]), None);
        assert_eq!(t.observe("s", Status::Error, &[]), Some(Trigger::Error));
        assert_eq!(t.observe("s", Status::Error, &[]), None);
    }

    #[test]
    fn review_findings_push() {
        let mut t = PushTracker::default();
        t.seed("s", Status::Idle, &[]);
        let review = card("review:4", AttentionKind::Review, 4);
        assert_eq!(
            t.observe("s", Status::Idle, std::slice::from_ref(&review)),
            Some(Trigger::Card(review.clone()))
        );
        assert_eq!(t.observe("s", Status::Idle, &[review]), None);
    }

    #[test]
    fn restored_sessions_dont_push_what_already_waited() {
        let mut t = PushTracker::default();
        let waiting = permission("r1", 2);
        t.seed("s", Status::NeedsInput, std::slice::from_ref(&waiting));
        assert_eq!(t.observe("s", Status::NeedsInput, &[waiting]), None);
        t.seed("e", Status::Error, &[]);
        assert_eq!(t.observe("e", Status::Error, &[]), None);
    }
}
