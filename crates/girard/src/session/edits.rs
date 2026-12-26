//! The changes of the transcript's edits: what each call's file was like
//! before it, and their drawn diffs.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::*;

use super::Session;
use super::search::{TextPart, find_matches};
use crate::edit_diff::{self, EditBase, FilePreview};
use crate::store::{ChatItem, TurnFile};

/// A file of an edit: its row in the transcript, and which of the files.
pub type EditKey = (usize, usize);

#[derive(Default)]
pub(super) struct Edits {
    /// What pending requests' files are like; a tool call keeps its own.
    bases: HashMap<usize, EditBase>,
    previews: HashMap<usize, Preview>,
    /// Files whose change is unfolded.
    open: HashSet<EditKey>,
    /// Files shown beyond [`edit_diff::SHOWN_LINES`].
    whole: HashSet<EditKey>,
}

struct Preview {
    files: Option<Rc<Vec<FilePreview>>>,
    theme: Arc<HighlightTheme>,
    _making: Option<Task<()>>,
}

impl Edits {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Drops the drawn diffs, which are made again when they show.
    pub(super) fn release(&mut self) {
        self.previews.clear();
    }
}

/// An edit's call, taken out of its transcript.
pub struct DeviceEdit {
    pub name: String,
    pub input: serde_json::Value,
    pub base: Option<EditBase>,
    /// Neither made nor refused yet.
    pub undecided: bool,
}

/// How an edit's lines show a running search: the query, whether it minds
/// case, and which of the row's matches is the current one.
pub struct EditSearch {
    pub query: String,
    pub case_sensitive: bool,
    pub current: Option<usize>,
}

impl EditSearch {
    pub fn matches(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        find_matches(text, &self.query, self.case_sensitive)
    }
}

impl Session {
    /// The tool, input and base of row `ix`, when it's a call or a request.
    fn edit_call(&self, ix: usize) -> Option<(&str, &serde_json::Value, Option<&EditBase>)> {
        match self.record.items.get(ix)? {
            ChatItem::Tool {
                name, input, edit, ..
            } => Some((name, input, edit.as_ref())),
            ChatItem::Permission {
                tool_name, input, ..
            } => Some((tool_name, input, self.edits.bases.get(&ix))),
            _ => None,
        }
    }

    /// The files row `ix` edits, as written in its call.
    pub fn edit_paths(&self, ix: usize) -> Vec<String> {
        self.edit_call(ix)
            .map(|(name, input, _)| edit_diff::paths(name, input))
            .unwrap_or_default()
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    /// Row `ix`'s edit, for a paired device to read; `None` when it isn't one.
    pub fn edit_for_device(&self, ix: usize) -> Option<DeviceEdit> {
        let undecided = match self.record.items.get(ix)? {
            ChatItem::Tool { result, .. } => result.is_none(),
            item => item.is_pending(),
        };
        let (name, input, base) = self.edit_call(ix)?;
        (!edit_diff::paths(name, input).is_empty()).then(|| DeviceEdit {
            name: name.to_string(),
            input: input.clone(),
            base: base.cloned(),
            undecided,
        })
    }

    /// Reads what row `ix`'s files are like before its tool changes them.
    pub(super) fn read_edit_base(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some((name, input, _)) = self.edit_call(ix) else {
            return;
        };
        if edit_diff::paths(name, input).is_empty() {
            return;
        }
        let (name, input) = (name.to_string(), input.clone());
        let id = self.call_id(ix);
        let cwd = self.record.cwd.clone();
        let reading = cx.background_spawn(async move { edit_diff::read_base(&name, &input, &cwd) });
        cx.spawn(async move |this, cx| {
            let Some(base) = reading.await else { return };
            this.update(cx, |this, cx| {
                // The conversation may have been cleared meanwhile.
                if this.call_id(ix) != id {
                    return;
                }
                match this.record.items.get_mut(ix) {
                    // The harness told with the result, and knows best: the
                    // file may have been read while it was written.
                    Some(ChatItem::Tool {
                        edit: Some(_),
                        result: Some(_),
                        ..
                    }) => return,
                    Some(ChatItem::Tool { edit, .. }) => *edit = Some(base),
                    _ => {
                        this.edits.bases.insert(ix, base);
                    }
                }
                this.edit_changed(ix, cx);
            })
            .ok();
        })
        .detach();
    }

    fn call_id(&self, ix: usize) -> Option<String> {
        match self.record.items.get(ix)? {
            ChatItem::Tool { id, .. } => Some(id.clone()),
            ChatItem::Permission { request_id, .. } => Some(request_id.clone()),
            _ => None,
        }
    }

    /// Takes what a running call turned out to do.
    pub(super) fn tool_input(&mut self, id: &str, new: serde_json::Value, cx: &mut Context<Self>) {
        let Some(&ix) = self.tool_index.get(id) else {
            return;
        };
        if let Some(ChatItem::Tool { input, edit, .. }) = self.record.items.get_mut(ix) {
            *input = new;
            *edit = None;
            self.edit_changed(ix, cx);
            self.read_edit_base(ix, cx);
        }
    }

    pub(super) fn edit_changed(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.edits.previews.remove(&ix);
        self.touch(ix);
        self.changed(cx);
    }

    /// The drawn changes of row `ix`, once they are made. Rows call it as
    /// they draw; it makes them on first use and after a theme switch.
    pub fn edit_preview(
        &mut self,
        ix: usize,
        cx: &mut Context<Self>,
    ) -> Option<Rc<Vec<FilePreview>>> {
        let theme = crate::code_editor::highlight_theme(cx);
        let mut shown = None;
        if let Some(preview) = self.edits.previews.get(&ix) {
            shown = preview.files.clone();
            if Arc::ptr_eq(&preview.theme, &theme) {
                return shown;
            }
        }
        let (name, input, base) = self.edit_call(ix)?;
        let (name, input, base) = (name.to_string(), input.clone(), base.cloned());
        let whole: HashSet<usize> = self
            .edits
            .whole
            .iter()
            .filter(|(row, _)| *row == ix)
            .map(|(_, file)| *file)
            .collect();
        let highlight = theme.clone();
        let making = cx.background_spawn(async move {
            let limit = |file: usize| match whole.contains(&file) {
                true => edit_diff::ALL_LINES,
                false => edit_diff::SHOWN_LINES,
            };
            edit_diff::preview(&name, &input, base.as_ref(), limit, &highlight)
        });
        let task = cx.spawn(async move |this, cx| {
            let files = making.await;
            this.update(cx, |this, cx| {
                if let Some(preview) = this.edits.previews.get_mut(&ix) {
                    preview.files = Some(Rc::new(files));
                    this.touch(ix);
                    this.changed(cx);
                }
            })
            .ok();
        });
        self.edits.previews.insert(
            ix,
            Preview {
                // What it showed stays until the new one is made.
                files: shown.clone(),
                theme,
                _making: Some(task),
            },
        );
        shown
    }

    /// Whether the change of `key` is unfolded: opened by the user, or by a
    /// search with a match in the row's lines.
    pub fn edit_open(&self, key: EditKey) -> bool {
        self.edits.open.contains(&key) || self.searched_in((key.0, TextPart::ToolInput))
    }

    pub fn toggle_edit(&mut self, key: EditKey, cx: &mut Context<Self>) {
        if !self.edits.open.remove(&key) {
            self.edits.open.insert(key);
        }
        self.touch(key.0);
        self.changed(cx);
    }

    /// Shows the lines of `key` that were left out.
    pub fn show_whole_edit(&mut self, key: EditKey, cx: &mut Context<Self>) {
        self.edits.whole.insert(key);
        if let Some(preview) = self.edits.previews.remove(&key.0) {
            // Keeps drawing what it has until the rest is ready.
            let shown = preview.files;
            self.edit_preview(key.0, cx);
            if let Some(preview) = self.edits.previews.get_mut(&key.0) {
                preview.files = shown;
            }
        }
        self.touch(key.0);
        self.changed(cx);
    }

    /// The files edited since the last turn ended, `start` being where this
    /// one began, if it's known. Only what its edit tools changed: a shell
    /// command's changes aren't known.
    pub(super) fn turn_files(&self, start: Option<usize>) -> Vec<TurnFile> {
        let items = &self.record.items;
        let after_last = items
            .iter()
            .rposition(|item| matches!(item, ChatItem::Result { .. }))
            .map_or(0, |ix| ix + 1);
        let mut files: Vec<TurnFile> = Vec::new();
        for item in items.iter().skip(after_last.max(start.unwrap_or(0))) {
            let ChatItem::Tool {
                name,
                input,
                result: Some(_),
                is_error: false,
                edit,
                ..
            } = item
            else {
                continue;
            };
            for change in edit_diff::files(name, input, edit.as_ref()) {
                let path = edit_diff::display_path(&change.path, &self.record.cwd);
                let ix = files.iter().position(|f| f.path == path);
                let ix = ix.unwrap_or_else(|| {
                    files.push(TurnFile {
                        path: path.to_string(),
                        ..Default::default()
                    });
                    files.len() - 1
                });
                files[ix].additions += change.additions;
                files[ix].deletions += change.deletions;
            }
        }
        files
    }

    /// The file `path` of a call names.
    pub fn edited_file(&self, path: &str) -> PathBuf {
        edit_diff::full_path(path, &self.record.cwd)
    }
}
