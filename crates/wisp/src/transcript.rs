//! A session's transcript: its items, shared so a save copies pointers
//! rather than the conversation, and a digest of what the rest of the app
//! asks of it (pending decisions, the task list, turn footers...), which
//! stands in for the items while they are on disk only.

use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

use crate::store::{ChatItem, Decision};
use crate::todos::Todo;

/// What the status, plan and merge checks need to know of the items.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestFlags {
    #[serde(default)]
    pub pending_permission: bool,
    #[serde(default)]
    pub pending_question: bool,
    #[serde(default)]
    pub pending_plan: bool,
    #[serde(default)]
    pub pending_mcp: bool,
    /// The latest turn asked a question that is pending or was cancelled.
    #[serde(default)]
    pub last_turn_question_open: bool,
    /// The latest turn has a permission request waiting.
    #[serde(default)]
    pub last_turn_permission_pending: bool,
    /// The latest message is the agent's, saying the merge is ready.
    #[serde(default)]
    pub merge_ready_reply: bool,
    /// The user wrote at least once.
    #[serde(default)]
    pub has_user: bool,
}

impl DigestFlags {
    fn of<'a>(items: impl DoubleEndedIterator<Item = &'a ChatItem> + Clone) -> Self {
        let mut flags = Self::default();
        let mut turn = Self::default();
        for item in items.clone() {
            match item {
                ChatItem::User { .. } => {
                    flags.has_user = true;
                    turn = Self::default();
                }
                ChatItem::ImplementationRequest { .. } => turn = Self::default(),
                ChatItem::Permission { decision, .. } if *decision == Decision::Pending => {
                    flags.pending_permission = true;
                    turn.last_turn_permission_pending = true;
                }
                ChatItem::Question { decision, .. } => {
                    if *decision == Decision::Pending {
                        flags.pending_question = true;
                    }
                    if matches!(decision, Decision::Pending | Decision::Cancelled) {
                        turn.last_turn_question_open = true;
                    }
                }
                ChatItem::Plan { decision, .. } if *decision == Decision::Pending => {
                    flags.pending_plan = true;
                }
                ChatItem::McpRequest { decision, .. } if *decision == Decision::Pending => {
                    flags.pending_mcp = true;
                }
                _ => {}
            }
        }
        flags.last_turn_question_open = turn.last_turn_question_open;
        flags.last_turn_permission_pending = turn.last_turn_permission_pending;
        flags.merge_ready_reply = matches!(
            items.rev().find(|item| matches!(
                item,
                ChatItem::Assistant { .. }
                    | ChatItem::User { .. }
                    | ChatItem::ImplementationRequest { .. }
            )),
            Some(ChatItem::Assistant { text, .. })
                if text.trim_end().ends_with("<wisp_merge_ready/>")
        );
        flags
    }

    /// A decision waits for the user.
    pub fn pending(&self) -> bool {
        self.pending_permission || self.pending_question || self.pending_plan || self.pending_mcp
    }

    /// As a restart leaves them: pending requests can no longer be answered.
    fn after_restart(mut self) -> Self {
        self.pending_permission = false;
        self.pending_question = false;
        self.pending_plan = false;
        self.pending_mcp = false;
        self.last_turn_permission_pending = false;
        self
    }
}

/// What the app shows of a transcript whose items are not loaded.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TranscriptDigest {
    pub item_count: usize,
    pub flags: DigestFlags,
    #[serde(default)]
    pub todos: Option<Vec<Todo>>,
    /// The latest user message or implementation request.
    #[serde(default)]
    pub last_request: Option<String>,
    /// The turn footers ([`ChatItem::Result`]), for token use and time.
    #[serde(default)]
    pub results: Vec<ChatItem>,
    /// The approved plan's item and its row.
    #[serde(default)]
    pub approved_plan: Option<(usize, ChatItem)>,
}

impl TranscriptDigest {
    /// The digest of `items`, `approved` being the approved plan's row.
    pub fn of(items: &Transcript, approved: Option<usize>) -> Self {
        Self {
            item_count: items.len(),
            flags: items.flags(),
            todos: items.todos(),
            last_request: items.last_request().map(str::to_string),
            results: items.results().cloned().collect(),
            approved_plan: approved.and_then(|ix| Some((ix, items.get(ix)?.clone()))),
        }
    }

    /// As a restart leaves it.
    pub fn after_restart(mut self) -> Self {
        self.flags = self.flags.after_restart();
        self
    }
}

/// Iterates a transcript's items. A named type rather than `impl Iterator`,
/// which the borrow checker must assume runs code when dropped.
pub type Iter<'a> =
    std::iter::Map<std::slice::Iter<'a, Arc<ChatItem>>, fn(&Arc<ChatItem>) -> &ChatItem>;

/// The items of a conversation, or their digest while they are on disk only.
#[derive(Clone, Default)]
pub struct Transcript {
    items: Vec<Arc<ChatItem>>,
    unloaded: Option<Arc<TranscriptDigest>>,
    /// Counts changes, so derived state can tell it is stale.
    rev: u64,
    flags: OnceLock<DigestFlags>,
}

impl std::fmt::Debug for Transcript {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match &self.unloaded {
            Some(digest) => write!(f, "Transcript(unloaded, {} items)", digest.item_count),
            None => f.debug_list().entries(self.iter()).finish(),
        }
    }
}

impl From<Vec<ChatItem>> for Transcript {
    fn from(items: Vec<ChatItem>) -> Self {
        Self {
            items: items.into_iter().map(Arc::new).collect(),
            ..Self::default()
        }
    }
}

impl Transcript {
    /// A transcript known by its digest only.
    pub fn unloaded(digest: TranscriptDigest) -> Self {
        Self {
            unloaded: Some(Arc::new(digest)),
            ..Self::default()
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.unloaded.is_none()
    }

    /// The digest of an unloaded transcript.
    pub fn digest(&self) -> Option<&TranscriptDigest> {
        self.unloaded.as_deref()
    }

    /// Reading the items of an unloaded transcript is a bug: it reads as
    /// empty, which would show or save the wrong thing.
    #[track_caller]
    fn loaded_items(&self) -> &[Arc<ChatItem>] {
        debug_assert!(self.is_loaded(), "read an unloaded transcript");
        &self.items
    }

    /// Counts changes to the items.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    // MARK: Reading

    #[track_caller]
    pub fn len(&self) -> usize {
        self.loaded_items().len()
    }

    #[track_caller]
    pub fn is_empty(&self) -> bool {
        self.loaded_items().is_empty()
    }

    /// The number of items, loaded or not.
    pub fn item_count(&self) -> usize {
        match &self.unloaded {
            Some(digest) => digest.item_count,
            None => self.items.len(),
        }
    }

    #[track_caller]
    pub fn get(&self, ix: usize) -> Option<&ChatItem> {
        self.loaded_items().get(ix).map(|item| &**item)
    }

    #[track_caller]
    pub fn last(&self) -> Option<&ChatItem> {
        self.loaded_items().last().map(|item| &**item)
    }

    #[track_caller]
    pub fn iter(&self) -> Iter<'_> {
        self.loaded_items()
            .iter()
            .map(Arc::as_ref as fn(&Arc<ChatItem>) -> &ChatItem)
    }

    // MARK: Changing

    /// Marks the items changed; every change goes through here.
    fn changed(&mut self) -> &mut Vec<Arc<ChatItem>> {
        assert!(self.is_loaded(), "changed an unloaded transcript");
        self.rev += 1;
        self.flags = OnceLock::new();
        &mut self.items
    }

    pub fn push(&mut self, item: ChatItem) {
        self.changed().push(Arc::new(item));
    }

    /// Item `ix` to change, copied first if a pending save still shares it.
    pub fn get_mut(&mut self, ix: usize) -> Option<&mut ChatItem> {
        self.changed().get_mut(ix).map(Arc::make_mut)
    }

    pub fn last_mut(&mut self) -> Option<&mut ChatItem> {
        self.changed().last_mut().map(Arc::make_mut)
    }

    pub fn set(&mut self, ix: usize, item: ChatItem) {
        self.changed()[ix] = Arc::new(item);
    }

    pub fn pop(&mut self) -> Option<ChatItem> {
        self.changed().pop().map(Arc::unwrap_or_clone)
    }

    pub fn clear(&mut self) {
        self.changed().clear();
    }

    pub fn truncate(&mut self, len: usize) {
        self.changed().truncate(len);
    }

    /// Cancels the requests still waiting for the user, which can no longer
    /// be answered; returns the first row changed.
    pub fn cancel_pending(&mut self) -> Option<usize> {
        let pending: Vec<usize> = self
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                matches!(
                    item,
                    ChatItem::Permission {
                        decision: Decision::Pending,
                        ..
                    } | ChatItem::Plan {
                        decision: Decision::Pending,
                        ..
                    } | ChatItem::Question {
                        decision: Decision::Pending,
                        ..
                    } | ChatItem::McpRequest {
                        decision: Decision::Pending,
                        ..
                    }
                )
            })
            .map(|(ix, _)| ix)
            .collect();
        for &ix in &pending {
            if let Some(
                ChatItem::Permission { decision, .. }
                | ChatItem::Plan { decision, .. }
                | ChatItem::Question { decision, .. }
                | ChatItem::McpRequest { decision, .. },
            ) = self.get_mut(ix)
            {
                *decision = Decision::Cancelled;
            }
        }
        pending.first().copied()
    }

    // MARK: Digest

    /// What the status checks need, loaded or not.
    pub fn flags(&self) -> DigestFlags {
        match &self.unloaded {
            Some(digest) => digest.flags,
            None => *self.flags.get_or_init(|| DigestFlags::of(self.iter())),
        }
    }

    /// The agent's task list, loaded or not.
    pub fn todos(&self) -> Option<Vec<Todo>> {
        match &self.unloaded {
            Some(digest) => digest.todos.clone(),
            None => crate::todos::todos(self.iter()),
        }
    }

    /// The latest user message or implementation request, loaded or not.
    pub fn last_request(&self) -> Option<&str> {
        match &self.unloaded {
            Some(digest) => digest.last_request.as_deref(),
            None => self.iter().rev().find_map(|item| match item {
                ChatItem::User { text, .. } | ChatItem::ImplementationRequest { text } => {
                    Some(text.as_str())
                }
                _ => None,
            }),
        }
    }

    /// The turn footers, loaded or not.
    pub fn results(&self) -> Box<dyn Iterator<Item = &ChatItem> + '_> {
        match &self.unloaded {
            Some(digest) => Box::new(digest.results.iter()),
            None => Box::new(
                self.iter()
                    .filter(|item| matches!(item, ChatItem::Result { .. })),
            ),
        }
    }

    /// Row `ix`, which an unloaded transcript knows if it is the approved
    /// plan.
    pub fn approved_plan(&self, ix: usize) -> Option<&ChatItem> {
        match &self.unloaded {
            Some(digest) => digest
                .approved_plan
                .as_ref()
                .filter(|(row, _)| *row == ix)
                .map(|(_, item)| item),
            None => self.get(ix),
        }
    }
}

impl std::ops::Index<usize> for Transcript {
    type Output = ChatItem;

    #[track_caller]
    fn index(&self, ix: usize) -> &ChatItem {
        &self.loaded_items()[ix]
    }
}

impl<'a> IntoIterator for &'a Transcript {
    type Item = &'a ChatItem;
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl Serialize for Transcript {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.is_loaded() {
            // Writing it would replace the conversation on disk with nothing.
            return Err(serde::ser::Error::custom("the transcript isn't loaded"));
        }
        serializer.collect_seq(self.items.iter().map(|item| &**item))
    }
}

impl<'de> Deserialize<'de> for Transcript {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Vec::<ChatItem>::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests;
