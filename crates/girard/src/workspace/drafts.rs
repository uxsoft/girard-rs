//! Keeps unsent messages across restarts: each conversation's draft and the
//! messages waiting in its queue, in a file of their own. A session's own
//! file holds its whole transcript, too much to write as one types.

use super::{composer::Draft, *};
use crate::session::QueuedMessage;
use gpui_kit::component::input::{InputContent, Position};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, ops::Range, time::Duration};

const FILE: &str = "drafts.json";
/// How long typing must pause before the drafts are saved.
const SAVE_AFTER: Duration = Duration::from_millis(500);

/// What one conversation has unsent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Unsent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft: Option<SavedDraft>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    queue: Vec<QueuedMessage>,
}

/// By session id.
type Saved = BTreeMap<String, Unsent>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedDraft {
    text: String,
    /// Commands and files put in as one piece.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tokens: Vec<SavedToken>,
    /// The cursor's line and character.
    #[serde(default)]
    cursor: (u32, u32),
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<store::SavedAttachment>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SavedToken {
    range: Range<usize>,
    id: String,
    label: String,
}

impl From<&Draft> for SavedDraft {
    fn from(draft: &Draft) -> Self {
        Self {
            text: draft.content.text().to_string(),
            tokens: draft
                .content
                .tokens()
                .iter()
                .map(|span| SavedToken {
                    range: span.range(),
                    id: span.token().id().to_string(),
                    label: span.token().label().to_string(),
                })
                .collect(),
            cursor: (draft.cursor.line, draft.cursor.character),
            attachments: draft.attachments.clone(),
        }
    }
}

impl From<SavedDraft> for Draft {
    fn from(saved: SavedDraft) -> Self {
        let mut content = InputContent::new(saved.text.clone());
        for token in saved.tokens {
            // One that no longer fits stays as the plain text it stands for.
            let Some(text) = saved.text.get(token.range.clone()) else {
                continue;
            };
            let inline = InlineToken::new(token.id, text.to_string()).with_label(token.label);
            if let Ok(with) = content.clone().with_token(token.range, inline) {
                content = with;
            }
        }
        Draft {
            content,
            cursor: Position::new(saved.cursor.0, saved.cursor.1),
            attachments: saved.attachments,
        }
    }
}

/// Gives each of `sessions` the queue it was closed with, held until the
/// user sends it on, and returns their drafts.
pub(super) fn restore(sessions: &[Entity<Session>], cx: &mut App) -> HashMap<String, Draft> {
    let mut saved: Saved = store::load_setting(FILE);
    let mut drafts = HashMap::new();
    for session in sessions {
        let id = session.read(cx).id().to_string();
        let Some(unsent) = saved.remove(&id) else {
            continue;
        };
        if !unsent.queue.is_empty() {
            session.update(cx, |s, _| s.restore_queue(unsent.queue));
        }
        if let Some(draft) = unsent.draft {
            drafts.insert(id, draft.into());
        }
    }
    drafts
}

impl Workspace {
    /// What every conversation has unsent now, the composer's own included.
    fn unsent(&self, cx: &App) -> Saved {
        let composed = self
            .composer_owner
            .clone()
            .map(|owner| (owner, self.composer_draft(cx)));
        self.sessions
            .iter()
            .filter_map(|session| {
                let s = session.read(cx);
                let draft = match &composed {
                    Some((owner, draft)) if owner == s.id() => Some(draft),
                    _ => self.drafts.get(s.id()),
                };
                let unsent = Unsent {
                    draft: draft.filter(|d| !d.is_empty()).map(SavedDraft::from),
                    queue: s.queue.clone(),
                };
                (unsent != Unsent::default()).then(|| (s.id().to_string(), unsent))
            })
            .collect()
    }

    /// Saves the drafts and queues once they stop changing for a moment.
    pub(super) fn drafts_changed(&mut self, cx: &mut Context<Self>) {
        self.drafts_save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            this.update(cx, |this, cx| this.save_drafts(cx)).ok();
        }));
    }

    /// Saves them now.
    pub(super) fn save_drafts(&mut self, cx: &App) {
        self.drafts_save = None;
        store::save_quietly(FILE, &self.unsent(cx), "the drafts");
    }
}

#[cfg(test)]
mod tests {
    use super::{Draft, InlineToken, InputContent, Position, SavedDraft};
    use crate::store::SavedAttachment;

    #[::core::prelude::v1::test]
    fn a_draft_comes_back_whole() {
        let content = InputContent::new("/review the diff")
            .with_token(
                0..7,
                InlineToken::new("command:review", "/review").with_label("review"),
            )
            .unwrap();
        let draft = Draft {
            content,
            cursor: Position::new(0, 9),
            attachments: vec![SavedAttachment::File {
                path: "/tmp/a.rs".into(),
            }],
        };
        let json = serde_json::to_string(&SavedDraft::from(&draft)).unwrap();
        let back: Draft = serde_json::from_str::<SavedDraft>(&json).unwrap().into();
        assert_eq!(back.content, draft.content);
        assert_eq!(back.cursor, draft.cursor);
        assert_eq!(back.attachments, draft.attachments);
        // A token the text doesn't hold any more is dropped, not the text.
        let mut broken: SavedDraft = serde_json::from_str(&json).unwrap();
        broken.text = "/re".into();
        let back: Draft = broken.into();
        assert_eq!(back.content, InputContent::new("/re"));
    }
}
