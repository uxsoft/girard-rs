//! Find in conversation. Messages, thinking and tool calls render through
//! text views the session owns, so a search counts, highlights and reveals
//! matches in exactly the text shown, even in rows scrolled away or collapsed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use gpui_kit::base::{RangeHighlight, RenderedText, TextViewState};
use gpui_kit::*;

use super::{Session, pretty_json};
use crate::chat::MAX_BLOCK_CHARS;
use crate::markdown::plain_text_markdown;
use crate::store::{ChatItem, ChatPresentation};
use crate::text::clip;

/// A piece of a transcript row shown in its own text view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TextPart {
    Body,
    ToolInput,
    ToolOutput,
}

/// A row's text view: the row's index and which of its parts.
pub type TextKey = (usize, TextPart);

/// The text a row's part shows.
pub struct PartText {
    /// What its view renders.
    pub markdown: String,
    /// The text as written, when the view shows it verbatim (see
    /// [`plain_text_markdown`]); `None` for Markdown.
    plain: Option<String>,
}

impl PartText {
    fn plain(text: String) -> Self {
        Self {
            markdown: plain_text_markdown(&text),
            plain: Some(text),
        }
    }
}

/// The parts of `item` shown in text views, and so searched.
fn parts(item: &ChatItem) -> &'static [TextPart] {
    match item {
        ChatItem::User {
            presentation:
                None
                | Some(
                    ChatPresentation::SessionMessage { .. }
                    | ChatPresentation::WakeupCall
                    | ChatPresentation::AutomationRun { .. }
                    | ChatPresentation::RemoteDevice { .. },
                ),
            ..
        }
        | ChatItem::Assistant {
            presentation: None, ..
        }
        | ChatItem::ImplementationRequest { .. }
        | ChatItem::Thinking { .. } => &[TextPart::Body],
        // Codex answers an edit with the change its input shows already.
        ChatItem::Tool {
            input,
            result: Some(result),
            is_error: false,
            ..
        } if !result.is_empty() && input["diff"].as_str() == Some(result) => &[TextPart::ToolInput],
        ChatItem::Tool {
            result: Some(_), ..
        } => &[TextPart::ToolInput, TextPart::ToolOutput],
        ChatItem::Tool { .. } => &[TextPart::ToolInput],
        _ => &[],
    }
}

/// The text `part` of `item` shows; rendering and search both take it from here.
/// `hide_plan` leaves out a reply's plan that a plan card shows instead.
pub fn part_text(item: &ChatItem, part: TextPart, busy: bool, hide_plan: bool) -> Option<PartText> {
    if !parts(item).contains(&part) {
        return None;
    }
    Some(match (item, part) {
        (
            ChatItem::User {
                text, presentation, ..
            },
            _,
        ) => {
            let body = if presentation.is_some() {
                crate::local_server::message_body(text)
            } else {
                text
            };
            PartText::plain(body.to_string())
        }
        (ChatItem::Assistant { text, .. }, _) => {
            let parsed = crate::plan_text::parse(text, busy);
            PartText {
                markdown: if hide_plan {
                    parsed.without_plan
                } else {
                    parsed.display
                },
                plain: None,
            }
        }
        (ChatItem::ImplementationRequest { text }, _) => PartText::plain(text.clone()),
        (ChatItem::Thinking { text }, _) => PartText::plain(clip(text, MAX_BLOCK_CHARS)),
        (
            ChatItem::Tool {
                name, input, edit, ..
            },
            TextPart::ToolInput,
        ) => PartText::plain(
            // An edit shows its change instead.
            crate::edit_diff::shown_text(name, input, edit.as_ref())
                .unwrap_or_else(|| clip(&pretty_json(input), MAX_BLOCK_CHARS)),
        ),
        (
            ChatItem::Tool {
                result: Some(result),
                ..
            },
            TextPart::ToolOutput,
        ) => PartText::plain(if result.is_empty() {
            "(no output)".into()
        } else {
            clip(result, MAX_BLOCK_CHARS)
        }),
        _ => return None,
    })
}

/// Rows a search opens to show a match in them.
fn collapsible(item: &ChatItem) -> bool {
    matches!(
        item,
        ChatItem::Thinking { .. } | ChatItem::Tool { .. } | ChatItem::ImplementationRequest { .. }
    )
}

/// One character of text or query as it is compared: a no-break space (which
/// keeps verbatim indentation) matches a space, and case may be folded.
fn fold(c: char, case_sensitive: bool, out: &mut Vec<char>) {
    let c = if c == '\u{a0}' { ' ' } else { c };
    if case_sensitive {
        out.push(c);
    } else {
        out.extend(c.to_lowercase());
    }
}

/// Whether Markdown `source` may render text matching `query`, checked
/// before rendering it: both without the markup characters and whitespace
/// rendering drops or changes, common entities decoded. Never wrong about a
/// reply that matches, so replies that can't skip their text view.
pub(crate) fn markdown_may_match(source: &str, query: &str, case_sensitive: bool) -> bool {
    /// Drops link destinations, `](…)`, which render as nothing.
    fn without_destinations(text: &str) -> std::borrow::Cow<'_, str> {
        if !text.contains("](") {
            return text.into();
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find("](") {
            out.push_str(&rest[..at + 1]);
            rest = &rest[at + 2..];
            match rest.find(')') {
                Some(end) => rest = &rest[end + 1..],
                None => break,
            }
        }
        out.push_str(rest);
        out.into()
    }
    /// Drops what lines start with that renders as nothing: quote and
    /// list markers, fences, table rules.
    fn without_line_markup(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut in_code = false;
        for line in text.lines() {
            let mut line = line.trim_start();
            if line.starts_with("```") || line.starts_with("~~~") {
                in_code = !in_code;
                continue;
            }
            // Code shows as written.
            if in_code {
                out.push_str(line);
                out.push('\n');
                continue;
            }
            if line.contains('-') && line.chars().all(|c| "|-: ".contains(c)) {
                continue;
            }
            loop {
                let before = line;
                line = line.trim_start_matches('>').trim_start();
                for bullet in ["- ", "* ", "+ "] {
                    line = line.strip_prefix(bullet).unwrap_or(line).trim_start();
                }
                let digits = line.chars().take_while(char::is_ascii_digit).count();
                if digits > 0
                    && let Some(rest) = line[digits..]
                        .strip_prefix('.')
                        .or_else(|| line[digits..].strip_prefix(')'))
                    && rest.starts_with(char::is_whitespace)
                {
                    line = rest.trim_start();
                }
                if line == before {
                    break;
                }
            }
            out.push_str(line);
            out.push('\n');
        }
        out
    }
    fn squash(text: &str, case_sensitive: bool) -> String {
        let decoded;
        let text = if text.contains('&') {
            decoded = text
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&#39;", "'")
                .replace("&nbsp;", " ")
                .replace("&amp;", "&");
            decoded.as_str()
        } else {
            text
        };
        let mut chars = Vec::with_capacity(text.len());
        for c in text.chars() {
            if !c.is_whitespace() && c != '\u{a0}' && !"*_`~\\#<>|[]".contains(c) {
                fold(c, case_sensitive, &mut chars);
            }
        }
        chars.into_iter().collect()
    }
    let needle = squash(query, case_sensitive);
    // Only markup and spaces: nothing to tell by.
    needle.is_empty()
        || squash(
            &without_line_markup(&without_destinations(source)),
            case_sensitive,
        )
        .contains(&needle)
}

/// The byte ranges of `text` matching `query`, in order and not overlapping.
pub(crate) fn find_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    let mut needle = Vec::new();
    for c in query.chars() {
        fold(c, case_sensitive, &mut needle);
    }
    let mut found = Vec::new();
    if needle.is_empty() {
        return found;
    }
    let mut folded = Vec::new();
    let mut skip_to = 0;
    for (start, _) in text.char_indices() {
        if start < skip_to {
            continue;
        }
        let mut matched = 0;
        let mut end = None;
        for (offset, c) in text[start..].char_indices() {
            folded.clear();
            fold(c, case_sensitive, &mut folded);
            let rest = &needle[matched..];
            if folded.len() > rest.len() || folded[..] != rest[..folded.len()] {
                break;
            }
            matched += folded.len();
            if matched == needle.len() {
                end = Some(start + offset + c.len_utf8());
                break;
            }
        }
        if let Some(end) = end {
            found.push(start..end);
            skip_to = end;
        }
    }
    found
}

/// A text view the session owns, rendered by its row.
pub(crate) struct OwnedTextView {
    pub state: Entity<TextViewState>,
    _observe: Subscription,
}

/// The search running over the transcript.
pub(crate) struct TranscriptSearch {
    query: String,
    case_sensitive: bool,
    /// Parts that may match, with the text last searched in each and the
    /// matches in it; ordered like the transcript.
    found: BTreeMap<TextKey, (RenderedText, Vec<Range<usize>>)>,
    /// Every match, in transcript order.
    matches: Vec<(TextKey, Range<usize>)>,
    current: Option<usize>,
    /// The user moved between matches; until then the newest is current.
    navigated: bool,
    /// Rows opened to show a match, closed again when the search ends.
    auto_expanded: HashSet<usize>,
}

impl TranscriptSearch {
    fn current_match(&self) -> Option<&(TextKey, Range<usize>)> {
        self.current.and_then(|i| self.matches.get(i))
    }

    /// Collects the matches of every part, keeping the current one when it
    /// survives, or else the one after where it was.
    fn rebuild(&mut self) {
        let previous = self.current_match().cloned();
        self.matches = self
            .found
            .iter()
            .flat_map(|(key, (_, ranges))| ranges.iter().map(|range| (*key, range.clone())))
            .collect();
        self.current = match previous {
            _ if self.matches.is_empty() => None,
            Some((key, range)) if self.navigated => Some(
                self.matches
                    .iter()
                    .position(|(k, r)| (*k, r.start) >= (key, range.start))
                    .unwrap_or(0),
            ),
            _ => Some(self.matches.len() - 1),
        };
    }
}

/// Text views the session owns, by row part. They live as long as the
/// transcript they show.
pub(crate) type TextViews = HashMap<TextKey, OwnedTextView>;

/// Text views kept for rows off screen, beyond which they're dropped.
const KEPT_TEXT_VIEWS: usize = 256;

impl Session {
    /// Drops the text views of rows not drawn last time once there are many:
    /// each holds its parsed text and two tasks, and a long conversation
    /// scrolled through would keep them all. A search keeps its views.
    pub(crate) fn trim_text_views(&mut self) {
        if self.text_views.len() <= KEPT_TEXT_VIEWS || self.search.is_some() {
            return;
        }
        let drawn = &self.laid_out;
        self.text_views.retain(|(row, _), _| drawn.contains(row));
        self.part_markdown.retain(|(row, _), _| drawn.contains(row));
    }

    /// What the text view of `part` of row `ix` shows. Rows draw on every
    /// frame the transcript does, so a message's Markdown is prepared again
    /// only when its text changed.
    pub(crate) fn part_markdown(&mut self, ix: usize, part: TextPart) -> Option<SharedString> {
        use std::hash::{Hash as _, Hasher as _};
        let busy = self.is_busy();
        let item = self.record.items.get(ix)?;
        let source = match (item, part) {
            (
                ChatItem::User { text, .. }
                | ChatItem::Assistant { text, .. }
                | ChatItem::ImplementationRequest { text }
                | ChatItem::Thinking { text },
                TextPart::Body,
            ) => text,
            // Tool parts show only while expanded.
            _ => return part_text(item, part, busy, false).map(|text| text.markdown.into()),
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        // A message from another session shows without its header.
        let presented = matches!(
            item,
            ChatItem::User {
                presentation: Some(_),
                ..
            }
        );
        // The reply leaves out its plan once a plan card shows it.
        let hide_plan = self.plan_shown_in_card(ix);
        (
            source,
            busy,
            presented,
            hide_plan,
            std::mem::discriminant(item),
        )
            .hash(&mut hasher);
        let stamp = hasher.finish();
        if let Some((cached, markdown)) = self.part_markdown.get(&(ix, part))
            && *cached == stamp
        {
            return Some(markdown.clone());
        }
        let markdown: SharedString = part_text(item, part, busy, hide_plan)?.markdown.into();
        self.part_markdown
            .insert((ix, part), (stamp, markdown.clone()));
        Some(markdown)
    }

    /// The text view showing `key`, created on first use and kept showing
    /// `markdown`. Doesn't re-render the session, so rows may call it.
    pub(crate) fn text_view(
        &mut self,
        key: TextKey,
        markdown: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextViewState> {
        if let Some(view) = self.text_views.get(&key) {
            let state = view.state.clone();
            state.update(cx, |s, cx| s.set_text(markdown, cx));
            return state;
        }
        let state = cx.new(|cx| TextViewState::markdown(markdown, cx));
        let observe = cx.observe(&state, move |this, state, cx| {
            this.text_view_changed(key, &state, cx)
        });
        self.text_views.insert(
            key,
            OwnedTextView {
                state: state.clone(),
                _observe: observe,
            },
        );
        state
    }

    /// The text views showing text exactly as written (see [`PartText`]),
    /// in transcript order: everything but replies, which render Markdown.
    pub(crate) fn verbatim_text_views(&self) -> Vec<Entity<TextViewState>> {
        let mut views = self
            .text_views
            .iter()
            .filter(|((row, _), _)| {
                !matches!(
                    self.record.items.get(*row),
                    Some(ChatItem::Assistant { .. })
                )
            })
            .collect::<Vec<_>>();
        views.sort_by_key(|(key, _)| **key);
        views
            .into_iter()
            .map(|(_, view)| view.state.clone())
            .collect()
    }

    /// Searches the transcript for `query`, selecting the newest match.
    pub fn set_search(&mut self, query: &str, case_sensitive: bool, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        let auto_expanded = match self.search.take() {
            Some(search) => {
                self.clear_highlights(search.found.keys(), cx);
                search.auto_expanded
            }
            None => HashSet::new(),
        };
        self.search = Some(TranscriptSearch {
            query: query.to_string(),
            case_sensitive,
            found: BTreeMap::new(),
            matches: Vec::new(),
            current: None,
            navigated: false,
            auto_expanded,
        });
        self.scan_for_search(0..self.record.items.len(), cx);
        self.matches_changed(|_| true, cx);
        cx.notify();
    }

    /// Moves to the next match (`delta` 1) or the previous one (-1), wrapping.
    pub fn search_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        let count = search.matches.len();
        let Some(current) = search.current.filter(|_| count > 0) else {
            return;
        };
        let previous = search.current_match().map(|(key, _)| *key);
        search.current = Some((current as isize + delta).rem_euclid(count as isize) as usize);
        search.navigated = true;
        let now = search.current_match().map(|(key, _)| *key);
        self.apply_highlights(|key| Some(*key) == previous || Some(*key) == now, cx);
        self.reveal_current(cx);
        cx.notify();
    }

    /// Ends the search: clears its highlights and closes the rows it opened.
    pub fn close_search(&mut self, cx: &mut Context<Self>) {
        let Some(search) = self.search.take() else {
            return;
        };
        self.clear_highlights(search.found.keys(), cx);
        for ix in search.auto_expanded {
            if self.expanded.remove(&ix) {
                self.touch(ix);
            }
        }
        self.changed(cx);
    }

    /// Whether a search has a match in the text of `key`.
    pub(super) fn searched_in(&self, key: TextKey) -> bool {
        self.search
            .as_ref()
            .and_then(|search| search.found.get(&key))
            .is_some_and(|(_, ranges)| !ranges.is_empty())
    }

    /// How a search marks the change of the edit in row `ix`, while it has
    /// a match there.
    pub fn edit_search(&self, ix: usize) -> Option<super::EditSearch> {
        let key = (ix, TextPart::ToolInput);
        let search = self.search.as_ref().filter(|_| self.searched_in(key))?;
        let current = search
            .current_match()
            .filter(|(k, _)| *k == key)
            .and_then(|(_, range)| search.found[&key].1.iter().position(|r| r == range));
        Some(super::EditSearch {
            query: search.query.clone(),
            case_sensitive: search.case_sensitive,
            current,
        })
    }

    /// How a search marks `text`, drawn in place of the Markdown `source` of
    /// a reply; the view itself marks only what it draws as text.
    pub fn inline_search(
        &self,
        text: &str,
        source: Option<Range<usize>>,
    ) -> Option<super::EditSearch> {
        let search = self.search.as_ref()?;
        let current = search.current_match().and_then(|(key, range)| {
            let (rendered, _) = search.found.get(key)?;
            let at = rendered.range_for_source(source?)?;
            let here = rendered.as_str().get(at.clone()) == Some(text)
                && at.start <= range.start
                && range.end <= at.end;
            let matches = find_matches(text, &search.query, search.case_sensitive);
            here.then(|| range.start - at.start)
                .and_then(|start| matches.iter().position(|m| m.start == start))
        });
        Some(super::EditSearch {
            query: search.query.clone(),
            case_sensitive: search.case_sensitive,
            current,
        })
    }

    pub fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// The current match's position and the number of matches, while searching.
    pub fn search_status(&self) -> Option<(Option<usize>, usize)> {
        self.search
            .as_ref()
            .map(|search| (search.current, search.matches.len()))
    }

    /// Keeps a running search in step with rows `range`, which were added or
    /// changed; `reset` when the transcript started over.
    pub(super) fn search_items_changed(
        &mut self,
        range: Range<usize>,
        reset: bool,
        cx: &mut Context<Self>,
    ) {
        if reset {
            self.text_views.clear();
            self.part_markdown.clear();
            self.edits.clear();
            if let Some(search) = &mut self.search {
                search.found.clear();
                search.auto_expanded.clear();
            }
        }
        if self.search.is_none() || range.is_empty() {
            return;
        }
        self.scan_for_search(range.clone(), cx);
        self.matches_changed(|key| range.contains(&key.0), cx);
    }

    /// Adds the parts of rows `range` that may match to the search and brings
    /// their views up to date, so they are searched again once parsed.
    fn scan_for_search(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        let Some(search) = &self.search else {
            return;
        };
        let (query, case_sensitive) = (search.query.clone(), search.case_sensitive);
        let busy = self.is_busy();
        let mut parts = Vec::new();
        for ix in range {
            let Some(item) = self.record.items.get(ix) else {
                break;
            };
            for part in [TextPart::Body, TextPart::ToolInput, TextPart::ToolOutput] {
                let key = (ix, part);
                let Some(text) = part_text(item, part, busy, self.plan_shown_in_card(ix)) else {
                    parts.push((key, None));
                    continue;
                };
                // Verbatim text shows as written, so text without a match
                // needs no view; Markdown is only known once rendered, but
                // its source tells which can't match.
                let may_match = !query.is_empty()
                    && match &text.plain {
                        Some(plain) => !find_matches(plain, &query, case_sensitive).is_empty(),
                        None => markdown_may_match(&text.markdown, &query, case_sensitive),
                    };
                parts.push((key, Some((text.markdown, may_match))));
            }
        }
        for (key, text) in parts {
            let state = match text {
                Some((markdown, may_match)) if may_match || self.text_views.contains_key(&key) => {
                    Some((self.text_view(key, &markdown, cx), may_match))
                }
                _ => None,
            };
            let Some(search) = &mut self.search else {
                return;
            };
            match state {
                Some((state, true)) => {
                    let text = state.read(cx).rendered_text();
                    let ranges = find_matches(text.as_str(), &query, case_sensitive);
                    search.found.insert(key, (text, ranges));
                }
                _ => {
                    if search.found.remove(&key).is_some() {
                        self.clear_highlights([&key], cx);
                    }
                }
            }
        }
    }

    /// Searches `key` again when its text changed, e.g. once it was parsed.
    fn text_view_changed(
        &mut self,
        key: TextKey,
        state: &Entity<TextViewState>,
        cx: &mut Context<Self>,
    ) {
        let Some(search) = &mut self.search else {
            return;
        };
        let Some((searched, ranges)) = search.found.get_mut(&key) else {
            return;
        };
        let text = state.read(cx).rendered_text();
        if *searched == text {
            return;
        }
        let found = find_matches(text.as_str(), &search.query, search.case_sensitive);
        *searched = text;
        if *ranges == found {
            return;
        }
        *ranges = found;
        let status = self.search_status();
        self.matches_changed(|k| *k == key, cx);
        if self.search_status() != status {
            cx.notify();
        }
    }

    /// Collects the matches again after those of the parts `changed` did,
    /// highlights them and, until the user moved between matches, shows the
    /// newest.
    fn matches_changed(&mut self, changed: impl Fn(&TextKey) -> bool, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        let previous = search.current_match().cloned();
        search.rebuild();
        let now = search.current_match().cloned();
        let navigated = search.navigated;
        self.apply_highlights(
            |key| {
                changed(key)
                    || previous.as_ref().is_some_and(|(k, _)| k == key)
                    || now.as_ref().is_some_and(|(k, _)| k == key)
            },
            cx,
        );
        if now != previous && !navigated {
            self.reveal_current(cx);
        }
    }

    /// Paints the matches of the parts `which` picks, the current one stronger.
    fn apply_highlights(&self, which: impl Fn(&TextKey) -> bool, cx: &mut Context<Self>) {
        let Some(search) = &self.search else {
            return;
        };
        let brand = crate::design::brand(cx);
        let current = search.current_match();
        for (key, (_, ranges)) in search.found.iter().filter(|(key, _)| which(key)) {
            let Some(view) = self.text_views.get(key) else {
                continue;
            };
            let highlights: Vec<_> = ranges
                .iter()
                .map(|range| {
                    let color = if current.is_some_and(|(k, r)| k == key && r == range) {
                        brand.accent.opacity(0.45)
                    } else {
                        brand.accent_soft
                    };
                    RangeHighlight::new(range.clone(), color)
                })
                .collect();
            view.state.update(cx, |s, cx| {
                if highlights.is_empty() {
                    s.clear_range_highlights(cx);
                } else if let Err(err) = s.set_range_highlights(highlights, cx) {
                    tracing::debug!("search highlights: {err:?}");
                }
            });
        }
    }

    fn clear_highlights<'a>(
        &self,
        keys: impl IntoIterator<Item = &'a TextKey>,
        cx: &mut Context<Self>,
    ) {
        for key in keys {
            if let Some(view) = self.text_views.get(key) {
                view.state.update(cx, |s, cx| s.clear_range_highlights(cx));
            }
        }
    }

    /// Shows the current match: opens its row if collapsed, brings a row that
    /// isn't laid out to the top, then scrolls its line into view.
    fn reveal_current(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        let Some((key, range)) = search.current_match().cloned() else {
            return;
        };
        let ix = key.0;
        if self.record.items.get(ix).is_some_and(collapsible) && self.expanded.insert(ix) {
            search.auto_expanded.insert(ix);
            self.touch(ix);
            self.changed(cx);
        }
        // A laid-out row only scrolls as far as its line needs, so the view
        // doesn't jump between matches on screen.
        if !self.laid_out.contains(&ix) {
            self.scroller.update(cx, |s, cx| s.scroll_to_item(ix, cx));
        }
        if let Some(view) = self.text_views.get(&key) {
            view.state.update(cx, |s, cx| {
                if let Err(err) = s.reveal_range(range, cx) {
                    tracing::debug!("search reveal: {err:?}");
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord, SessionRecord};
    use serde_json::json;
    use std::prelude::v1::test;

    fn ranges<'a>(text: &'a str, query: &str, case_sensitive: bool) -> Vec<&'a str> {
        find_matches(text, query, case_sensitive)
            .into_iter()
            .map(|r| &text[r])
            .collect()
    }

    #[test]
    fn matches_ignore_case_unless_asked() {
        assert_eq!(ranges("Foo foo FOO", "foo", false), ["Foo", "foo", "FOO"]);
        assert_eq!(ranges("Foo foo FOO", "foo", true), ["foo"]);
        assert_eq!(ranges("ÄÖ äö", "äö", false), ["ÄÖ", "äö"]);
        assert!(ranges("anything", "", false).is_empty());
    }

    #[test]
    fn matches_do_not_overlap_and_keep_byte_offsets() {
        assert_eq!(find_matches("aaaa", "aa", true), [0..2, 2..4]);
        // 'İ' lowercases to two characters; offsets still index the original.
        let text = "İx ix";
        assert_eq!(ranges(text, "x", false), ["x", "x"]);
        assert_eq!(ranges(text, "i\u{307}x", false), ["İx"]);
        assert_eq!(
            ranges("\u{a0}\u{a0}let", "  let", true),
            ["\u{a0}\u{a0}let"]
        );
    }

    fn session(cx: &mut TestAppContext) -> Entity<Session> {
        cx.update(gpui_kit::init);
        let project = ProjectRecord::new("Test".into(), "/tmp".into());
        let mut record = SessionRecord::new(&project, AgentSetup::default());
        record.items = crate::transcript::Transcript::from(vec![
            ChatItem::User {
                text: "find foo please".into(),
                presentation: None,
                attachments: Vec::new(),
                at: None,
            },
            ChatItem::Thinking {
                text: "thinking about Foo".into(),
            },
            ChatItem::Tool {
                id: "t1".into(),
                name: "Bash".into(),
                input: json!({ "command": "grep foo" }),
                result: Some("no match".into()),
                images: Vec::new(),
                is_error: false,
                nested: false,
                edit: None,
            },
            ChatItem::Assistant {
                text: "**bold** foo".into(),
                presentation: None,
            },
        ]);
        cx.new(|cx| Session::new(record, cx))
    }

    #[gpui_kit::test]
    fn finds_matches_in_messages_thinking_and_tools(cx: &mut TestAppContext) {
        let session = session(cx);
        session.update(cx, |s, cx| s.set_search("foo", false, cx));
        cx.run_until_parked();
        // User, thinking, tool input, assistant; the newest is current.
        assert_eq!(
            session.read_with(cx, |s, _| s.search_status()),
            Some((Some(3), 4))
        );
        session.update(cx, |s, cx| s.search_step(1, cx));
        assert_eq!(
            session.read_with(cx, |s, _| s.search_status()),
            Some((Some(0), 4))
        );
        session.update(cx, |s, cx| s.search_step(-1, cx));
        session.update(cx, |s, cx| s.search_step(-1, cx));
        // The tool's match opens its row.
        session.read_with(cx, |s, _| {
            assert_eq!(s.search_status(), Some((Some(2), 4)));
            assert!(s.expanded.contains(&2));
        });
        session.update(cx, |s, cx| s.set_search("Foo", true, cx));
        cx.run_until_parked();
        assert_eq!(
            session.read_with(cx, |s, _| s.search_status()),
            Some((Some(0), 1))
        );
        session.update(cx, |s, cx| s.close_search(cx));
        session.read_with(cx, |s, _| {
            assert_eq!(s.search_status(), None);
            assert!(s.expanded.is_empty());
        });
    }

    #[gpui_kit::test]
    fn keeps_counting_as_the_transcript_grows(cx: &mut TestAppContext) {
        let session = session(cx);
        session.update(cx, |s, cx| s.set_search("foo", false, cx));
        cx.run_until_parked();
        session.update(cx, |s, cx| {
            s.push(ChatItem::Assistant {
                text: "more foo and foo".into(),
                presentation: None,
            });
            s.changed(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            session.read_with(cx, |s, _| s.search_status()).unwrap().1,
            6
        );
    }

    /// Whatever a reply renders, a search for any part of it passes the
    /// check on its source.
    #[gpui_kit::test]
    fn markdown_sources_admit_every_rendered_match(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let sources = [
            "**bold** text and `code` _em_",
            "A [link](https://example.com/x) here, and <https://auto.link>",
            "1. one\n2. two\n   - nested *item*",
            "| a | b |\n|---|---|\n| c_d | e |",
            "> quoted *em* text\n> more",
            "Use &lt;div&gt; &amp; tags &quot;x&quot;",
            "line one\nline two  \nhard break",
            "# Heading\n\npara_with_underscores and snake_case",
            "```rust\nfn main() {\n    let x = 1;\n}\n```",
            "~~strike~~ text \\*not em\\*",
            "Inline `a*b` and **x**y**z**",
            "Config:\n\n```yaml\n- name: x\n  1. not a list\n| a |\n```\nafter",
        ];
        for source in sources {
            let view = cx.new(|cx| TextViewState::markdown(source, cx));
            cx.run_until_parked();
            let rendered = view.read_with(cx, |v, _| v.rendered_text().as_str().to_string());
            let chars: Vec<char> = rendered.chars().collect();
            for start in 0..chars.len() {
                for len in 1..=8.min(chars.len() - start) {
                    let query: String = chars[start..start + len].iter().collect();
                    if query.trim().is_empty() {
                        continue;
                    }
                    for case_sensitive in [false, true] {
                        assert!(
                            markdown_may_match(source, &query, case_sensitive),
                            "{query:?} renders from {source:?} as {rendered:?}"
                        );
                    }
                }
            }
        }
        assert!(!markdown_may_match("**bold** text", "missing", false));
        assert!(markdown_may_match("**fn** main()", "fn main(", false));
        assert!(!markdown_may_match("Foo", "foo", true));
    }
}
