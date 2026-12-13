//! Naming a file in a message: typing `@` and part of its name lists the
//! files of the conversation's folder, and picking one puts its path in.

use super::*;
use crate::canvas::branch::Target;
use crate::file_index::{self, Hits};
use std::ops::Range;

/// Files listed in each group.
const SHOWN: usize = 40;

/// The `@` and what is typed after it, up to the cursor.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mention {
    /// The folder its file is below.
    dir: PathBuf,
    pub range: Range<usize>,
    query: String,
}

/// The files found for a query.
pub(super) struct FileHits {
    dir: PathBuf,
    query: String,
    hits: Hits,
}

/// The mention the cursor at `caret` is in: an `@` at the start of a word,
/// with no space since. `in_token` tells the parts already put in.
fn mention_at(
    text: &str,
    caret: usize,
    in_token: impl Fn(usize) -> bool,
) -> Option<(Range<usize>, String)> {
    let before = text.get(..caret)?;
    let start = before.rfind(|c: char| c == '@' || c.is_whitespace())?;
    let query = before[start..].strip_prefix('@')?;
    let at_word_start = before[..start]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    (at_word_start && !in_token(start)).then(|| (start..caret, query.to_string()))
}

impl Workspace {
    fn mention_now(&self, cx: &App) -> Option<Mention> {
        let dir = self.active.as_ref()?.read(cx).record.cwd.clone();
        let composer = self.composer.read(cx);
        let tokens = composer.tokens();
        let (range, query) = mention_at(&composer.value(), composer.cursor(), |at| {
            tokens.iter().any(|token| token.range().contains(&at))
        })?;
        Some(Mention { dir, range, query })
    }

    /// Follows the composer: its text, and its cursor, which moves without
    /// changing the text.
    pub(super) fn follow_mention(&mut self, cx: &mut Context<Self>) {
        let mention = self.mention_now(cx);
        if mention == self.mention {
            return;
        }
        // Esc closes the list for this `@`, however it goes on.
        let dismissed = self.mention_dismissed.take().filter(|at| {
            mention
                .as_ref()
                .is_some_and(|mention| mention.range.start == *at)
        });
        self.mention_dismissed = dismissed;
        self.mention = mention;
        self.completion_ix = 0;
        self.completion_scroll.scroll_to_item(0);
        self.find_mentioned(cx);
        cx.notify();
    }

    /// Looks the mention's files up in the background.
    pub(super) fn find_mentioned(&mut self, cx: &mut Context<Self>) {
        let Some(Mention { dir, query, .. }) = self.mention.clone() else {
            self.file_hits = None;
            self._file_search = None;
            return;
        };
        if self.file_hits.as_ref().is_some_and(|hits| hits.dir != dir) {
            self.file_hits = None;
        }
        let target = self.merge_target(&dir);
        let indexes = file_index::hub(cx);
        indexes.update(cx, |indexes, cx| indexes.refresh(&dir, target, cx));
        let Some(index) = indexes.read(cx).get(&dir) else {
            return;
        };
        let finding = cx.background_spawn(async move {
            let hits = index.find(&query, SHOWN);
            FileHits { dir, query, hits }
        });
        self._file_search = Some(cx.spawn(async move |this, cx| {
            let found = finding.await;
            this.update(cx, |this, cx| {
                this.file_hits = Some(found);
                cx.notify();
            })
            .ok();
        }));
    }

    /// What the branch in folder `dir` merges into, when it's a ticket's.
    pub(super) fn merge_target(&self, dir: &std::path::Path) -> Option<Target> {
        let mut tickets = self.workflow.tickets.iter();
        let ticket = tickets.find(|t| t.worktree == dir)?;
        Some(Target {
            project: self.project(&ticket.project_id)?.clone(),
            branch: ticket.target.clone(),
            base: ticket.base.clone(),
        })
    }

    /// The files to offer for the mention being typed.
    pub(super) fn mentioned(&self) -> Option<Hits> {
        let mention = self.mention.as_ref()?;
        if self.mention_dismissed == Some(mention.range.start) {
            return None;
        }
        Some(self.file_hits.as_ref()?.hits.clone())
    }

    /// Puts the `ix`-th file offered in for the mention.
    pub(super) fn insert_mention(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(mention), Some(found)) = (self.mention.clone(), &self.file_hits) else {
            return;
        };
        let mut hit = found.hits.get(ix).cloned();
        if found.query != mention.query {
            // Typed on since the list was made: take its best match now.
            let index = file_index::hub(cx).read(cx).get(&mention.dir);
            hit = index.and_then(|index| index.find(&mention.query, 1).get(0).cloned());
        }
        let Some(hit) = hit else { return };
        self.composer.update(cx, |composer, cx| {
            let label = format!("@{}", hit.name());
            let token = InlineToken::new(format!("file:{}", hit.path), hit.path.clone());
            let put = composer.replace_range_with_token(
                mention.range.clone(),
                token.with_label(label),
                window,
                cx,
            );
            let spaced = composer.value()[composer.cursor()..].starts_with(char::is_whitespace);
            if put.is_ok() && !spaced {
                composer.insert(" ", window, cx);
            }
            composer.focus(window, cx);
        });
        self.mention = None;
        self.file_hits = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn query(text: &str) -> Option<String> {
        // `|` is the cursor.
        let caret = text.find('|').unwrap();
        mention_at(&text.replace('|', ""), caret, |_| false).map(|m| m.1)
    }

    #[test]
    fn a_mention_starts_a_word() {
        assert_eq!(query("@|"), Some("".into()));
        assert_eq!(query("look at @sess|"), Some("sess".into()));
        assert_eq!(query("look at @se|ss"), Some("se".into()));
        assert_eq!(query("a\n@b/c.rs|"), Some("b/c.rs".into()));
        assert_eq!(query("mail me@example|"), None);
        assert_eq!(query("@sess |"), None);
        assert_eq!(query("no|"), None);
        assert_eq!(query("|@sess"), None);
        assert!(mention_at("@a", 2, |at| at == 0).is_none(), "in a token");
    }
}
