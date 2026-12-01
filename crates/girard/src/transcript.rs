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
    /// Review findings wait for the user to send or dismiss them.
    #[serde(default)]
    pub pending_review: bool,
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
                ChatItem::ReviewFindings { decision, .. } if *decision == Decision::Pending => {
                    flags.pending_review = true;
                }
                ChatItem::McpRequest { decision, .. }
                | ChatItem::ComputerAccess { decision, .. }
                | ChatItem::Elicitation { decision, .. }
                    if *decision == Decision::Pending =>
                {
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
                if crate::kanban::strip_merge_ready(text).is_some()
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
    /// The session file an unloaded transcript is read back from.
    source: Option<Arc<std::path::Path>>,
    /// Reading it back failed: it shows empty and is never written, which
    /// would replace the conversation on disk.
    failed: bool,
    /// Counts changes, so derived state can tell it is stale.
    rev: u64,
    flags: OnceLock<DigestFlags>,
    /// Where each card is, by its request id.
    requests: OnceLock<std::collections::HashMap<String, usize>>,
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

    /// A transcript known by its digest, its items kept in session file
    /// `source`.
    pub fn unloaded_from(digest: TranscriptDigest, source: &std::path::Path) -> Self {
        Self {
            source: Some(source.into()),
            ..Self::unloaded(digest)
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.unloaded.is_none()
    }

    /// The items, read from the session file for a peek if they aren't
    /// loaded (empty if that fails).
    pub fn peek(&self) -> std::borrow::Cow<'_, Transcript> {
        match (&self.unloaded, &self.source) {
            (Some(_), Some(source)) => {
                std::borrow::Cow::Owned(crate::store::read_transcript(source).unwrap_or_default())
            }
            (Some(_), None) => std::borrow::Cow::Owned(Transcript::default()),
            (None, _) => std::borrow::Cow::Borrowed(self),
        }
    }

    /// Drops the items, which are on disk at `source`, keeping `digest`.
    /// The revision keeps counting, so a later change never looks like
    /// one seen before it was unloaded.
    pub fn unload(&mut self, digest: TranscriptDigest, source: &std::path::Path) {
        let rev = self.rev + 1;
        *self = Self {
            rev,
            ..Self::unloaded_from(digest, source)
        };
    }

    /// Takes `loaded`'s items, read back elsewhere.
    pub fn replace_with(&mut self, loaded: Transcript) {
        let rev = self.rev + 1;
        *self = Self { rev, ..loaded };
    }

    /// Reading the items back failed.
    pub fn is_failed(&self) -> bool {
        self.failed
    }

    /// Reads the items back from the session file; `true` if they weren't
    /// loaded. On failure the transcript is left empty and never written.
    pub fn load(&mut self) -> anyhow::Result<bool> {
        if self.is_loaded() {
            return Ok(false);
        }
        let read = match &self.source {
            Some(source) => crate::store::read_transcript(source),
            None => Err(anyhow::anyhow!("the transcript has no file to read")),
        };
        let rev = self.rev + 1;
        match read {
            Ok(items) => {
                *self = Self { rev, ..items };
                Ok(true)
            }
            Err(err) => {
                *self = Self {
                    rev,
                    failed: true,
                    ..Self::default()
                };
                Err(err)
            }
        }
    }

    /// The digest of an unloaded transcript.
    pub fn digest(&self) -> Option<&TranscriptDigest> {
        self.unloaded.as_deref()
    }

    /// Reading the items of an unloaded transcript is a bug: it reads as
    /// empty, which would show or save the wrong thing. Tests fail on it;
    /// the app logs it once per call site rather than crash.
    #[track_caller]
    fn loaded_items(&self) -> &[Arc<ChatItem>] {
        #[cfg(test)]
        assert!(self.is_loaded(), "read an unloaded transcript");
        #[cfg(not(test))]
        if !self.is_loaded() {
            unloaded_read(std::panic::Location::caller());
        }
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

    /// Marks the items changed; every change goes through here. Items not
    /// loaded are read back first, so a change never replaces them.
    fn changed(&mut self) -> &mut Vec<Arc<ChatItem>> {
        if let Err(err) = self.load() {
            tracing::error!("Can't read the conversation back: {err:#}");
        }
        self.rev += 1;
        self.flags = OnceLock::new();
        self.requests = OnceLock::new();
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

    pub fn remove(&mut self, ix: usize) -> ChatItem {
        Arc::unwrap_or_clone(self.changed().remove(ix))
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
                    } | ChatItem::ComputerAccess {
                        decision: Decision::Pending,
                        ..
                    } | ChatItem::Elicitation {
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
                | ChatItem::McpRequest { decision, .. }
                | ChatItem::ComputerAccess { decision, .. }
                | ChatItem::Elicitation { decision, .. },
            ) = self.get_mut(ix)
            {
                *decision = Decision::Cancelled;
            }
        }
        pending.first().copied()
    }

    /// The row of the card with `request_id`: a permission, plan, question,
    /// MCP request, computer access or elicitation.
    pub fn find_request(&self, request_id: &str) -> Option<usize> {
        if !self.is_loaded() {
            return None;
        }
        self.requests
            .get_or_init(|| {
                self.iter()
                    .enumerate()
                    .filter_map(|(ix, item)| Some((card_request_id(item)?.to_string(), ix)))
                    .collect()
            })
            .get(request_id)
            .copied()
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

    #[track_caller]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl Serialize for Transcript {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.is_loaded() || self.failed {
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

/// Logs a read of an unloaded transcript at `caller`, once per call site,
/// with the backtrace that leads there.
#[cfg(not(test))]
fn unloaded_read(caller: &'static std::panic::Location<'static>) {
    use std::sync::Mutex;
    // Few call sites read items: a list is enough.
    static LOGGED: Mutex<Vec<&'static std::panic::Location<'static>>> = Mutex::new(Vec::new());
    let mut logged = LOGGED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let first = !logged.contains(&caller);
    if first {
        logged.push(caller);
    }
    drop(logged);
    if first {
        let backtrace = std::backtrace::Backtrace::force_capture();
        tracing::error!("read an unloaded transcript at {caller}\n{backtrace}");
    }
}

#[cfg(test)]
mod tests;

/// The request id of a card the user answers.
pub fn card_request_id(item: &ChatItem) -> Option<&str> {
    match item {
        ChatItem::Permission { request_id, .. }
        | ChatItem::Plan { request_id, .. }
        | ChatItem::Question { request_id, .. }
        | ChatItem::McpRequest { request_id, .. }
        | ChatItem::ComputerAccess { request_id, .. } => Some(request_id),
        ChatItem::Elicitation { request, .. } => Some(&request.request_id),
        _ => None,
    }
}
