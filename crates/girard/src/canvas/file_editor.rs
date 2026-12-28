//! The canvas's Editor tool: one text file in the code editor. It follows
//! the file on disk while shown, and saves only over the version it loaded.

use crate::design::px;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::markdown_viewer::MAX_FILE_BYTES;
use crate::code_editor::{self, CodeEditor, CodeEditorEvent};

/// How often an open file is checked for changes.
const POLL: Duration = Duration::from_secs(1);

/// When and how big the file was when read; a change in either means it
/// changed on disk.
pub type Stamp = Option<(SystemTime, u64)>;

pub fn file_stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// What reading the file found.
#[derive(Clone, Debug, PartialEq)]
pub enum Loaded {
    Text(String),
    Missing,
    Unreadable(String),
}

pub fn read(path: &Path) -> Loaded {
    read_with(path, || None, |text| text)
}

/// Reads the file at `path` as text, through `text`. `early` may answer for
/// a file that exists before its size and contents are checked.
pub fn read_with(
    path: &Path,
    early: impl FnOnce() -> Option<String>,
    text: impl FnOnce(String) -> String,
) -> Loaded {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Loaded::Missing,
        Err(e) => return Loaded::Unreadable(format!("Couldn't read this file: {e}")),
    };
    if !meta.is_file() {
        return Loaded::Unreadable("This isn't a file.".into());
    }
    if let Some(found) = early() {
        return Loaded::Text(found);
    }
    if meta.len() > MAX_FILE_BYTES {
        return Loaded::Unreadable("This file is larger than 5 MB.".into());
    }
    match std::fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(found) => Loaded::Text(text(found)),
            Err(_) => Loaded::Unreadable("This file isn't text.".into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Loaded::Missing,
        Err(e) => Loaded::Unreadable(format!("Couldn't read this file: {e}")),
    }
}

/// Writes `text` over `path` when it is still as `expected` found it.
/// Writing in place keeps the file's permissions and links.
pub fn write_if_unchanged(path: &Path, text: &str, expected: Stamp) -> Result<Stamp, String> {
    if file_stamp(path) != expected {
        return Err("The file changed on disk since it was opened.".into());
    }
    std::fs::write(path, text).map_err(|e| format!("Couldn't save: {e}"))?;
    Ok(file_stamp(path))
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Loading,
    Ready,
    Missing,
    Unreadable(String),
}

/// What changed on disk under unsaved edits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Conflict {
    Changed,
    Deleted,
}

pub enum FileEditorEvent {
    /// The tab may close now: saved, discarded or clean.
    Close,
}

pub struct FileEditor {
    path: PathBuf,
    editor: Entity<CodeEditor>,
    state: State,
    /// The file as last read or saved.
    stamp: Stamp,
    /// The file as last looked at, which under unsaved edits may be newer.
    seen: Stamp,
    conflict: Option<Conflict>,
    /// Closing the tab waits on the user's answer about unsaved changes.
    confirm_close: bool,
    saving: bool,
    error: Option<String>,
    /// The 1-based line to put the cursor on once the file has loaded.
    pending_line: Option<u32>,
    _poll: Task<()>,
    _subscription: Subscription,
}

impl EventEmitter<FileEditorEvent> for FileEditor {}

impl FileEditor {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            CodeEditor::new(
                String::new(),
                code_editor::Options::for_path(&path),
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &CodeEditorEvent, window, cx| match event {
                CodeEditorEvent::Changed => {
                    this.error = None;
                    cx.notify();
                }
                CodeEditorEvent::Save => this.save(false, window, cx),
            },
        );
        let poll = cx.spawn_in(window, async move |this, cx| {
            super::poll::follow(&this, cx, POLL, async |cx, first| {
                let (path, seen, behind) = this.read_with(cx, |this, cx| {
                    // Edits that kept a newer version out may be undone.
                    let behind = this.stamp != this.seen && !this.is_dirty(cx);
                    (this.path.clone(), this.seen, behind)
                })?;
                let loaded = cx
                    .background_executor()
                    .spawn(async move {
                        let now = file_stamp(&path);
                        (now != seen || first || behind).then(|| (now, read(&path)))
                    })
                    .await;
                if let Some((stamp, loaded)) = loaded {
                    this.update_in(cx, |this, window, cx| {
                        this.loaded(stamp, loaded, window, cx)
                    })?;
                }
                Ok(())
            })
            .await
        });
        Self {
            path,
            editor,
            state: State::Loading,
            stamp: None,
            seen: None,
            conflict: None,
            confirm_close: false,
            saving: false,
            error: None,
            pending_line: None,
            _poll: poll,
            _subscription: subscription,
        }
    }

    /// Replaces the text as an edit, for previews.
    #[cfg(test)]
    pub fn preview_edit(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.replace_text(text, window, cx));
    }

    /// Puts the cursor on 1-based `line`, once the file has loaded.
    pub fn go_to_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        if self.state == State::Ready {
            self.editor
                .update(cx, |editor, cx| editor.go_to_line(line, window, cx));
        } else {
            self.pending_line = Some(line);
        }
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.state == State::Ready && self.editor.read(cx).is_dirty(cx)
    }

    /// Asks before closing over unsaved changes; emits
    /// [`FileEditorEvent::Close`] once the tab may close.
    pub fn request_close(&mut self, cx: &mut Context<Self>) {
        if self.is_dirty(cx) {
            self.confirm_close = true;
            cx.notify();
        } else {
            cx.emit(FileEditorEvent::Close);
        }
    }

    /// A read of the file at `stamp`; unsaved edits are never replaced.
    fn loaded(
        &mut self,
        stamp: Stamp,
        loaded: Loaded,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dirty = self.is_dirty(cx);
        self.seen = stamp;
        match loaded {
            Loaded::Text(text) => {
                if dirty {
                    if text != self.editor.read(cx).original() {
                        self.conflict = Some(Conflict::Changed);
                    }
                } else {
                    if self.editor.read(cx).text(cx) != text {
                        self.editor
                            .update(cx, |editor, cx| editor.set_text(text, window, cx));
                    }
                    self.state = State::Ready;
                    self.conflict = None;
                    self.stamp = stamp;
                    if let Some(line) = self.pending_line.take() {
                        self.editor
                            .update(cx, |editor, cx| editor.go_to_line(line, window, cx));
                    }
                }
            }
            Loaded::Missing if dirty => self.conflict = Some(Conflict::Deleted),
            Loaded::Missing => {
                self.state = State::Missing;
                self.stamp = stamp;
            }
            Loaded::Unreadable(error) if !dirty => {
                self.state = State::Unreadable(error);
                self.stamp = stamp;
            }
            Loaded::Unreadable(_) => {}
        }
        cx.notify();
    }

    /// Saves the text; `overwrite` replaces whatever is on disk now.
    fn save(&mut self, overwrite: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.state != State::Ready {
            return;
        }
        if self.conflict.is_some() && !overwrite {
            self.error = Some("The file changed on disk. Reload it or keep your version.".into());
            cx.notify();
            return;
        }
        let path = self.path.clone();
        let text = self.editor.read(cx).text(cx);
        let expected = if overwrite {
            file_stamp(&path)
        } else {
            self.stamp
        };
        self.saving = true;
        self.error = None;
        cx.notify();
        let closing = self.confirm_close;
        cx.spawn_in(window, async move |this, cx| {
            let written = cx
                .background_executor()
                .spawn({
                    let text = text.clone();
                    async move { write_if_unchanged(&path, &text, expected) }
                })
                .await;
            this.update_in(cx, |this, _, cx| {
                this.saving = false;
                match written {
                    Ok(stamp) => {
                        this.stamp = stamp;
                        this.seen = stamp;
                        this.conflict = None;
                        // Edits made while saving stay unsaved.
                        this.editor.update(cx, |editor, cx| {
                            if editor.text(cx) == text {
                                editor.mark_saved(cx);
                            }
                        });
                        if closing {
                            this.confirm_close = false;
                            cx.emit(FileEditorEvent::Close);
                        }
                    }
                    Err(error) => {
                        if expected != file_stamp(&this.path) {
                            this.conflict = Some(Conflict::Changed);
                        }
                        this.error = Some(error);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Drops unsaved edits for what is on disk now.
    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stamp = file_stamp(&self.path);
        let loaded = read(&self.path);
        self.conflict = None;
        self.error = None;
        if let Loaded::Text(text) = &loaded {
            self.editor
                .update(cx, |editor, cx| editor.set_text(text.clone(), window, cx));
        } else {
            let original = self.editor.read(cx).original().to_string();
            self.editor
                .update(cx, |editor, cx| editor.set_text(original, window, cx));
        }
        self.loaded(stamp, loaded, window, cx);
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let path = self.path.clone();
        let dirty = self.is_dirty(cx);
        h_flex()
            .flex_shrink_0()
            .gap_2()
            .pl_4()
            .pr_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.path.to_string_lossy().into_owned()),
            )
            .when(dirty, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Unsaved"),
                )
            })
            .when(self.state == State::Ready, |this| {
                this.child(
                    crate::design::button("file-editor-save")
                        .label(if self.saving { "Saving…" } else { "Save" })
                        .xsmall()
                        .map(|b| if dirty { b.primary() } else { b.ghost() })
                        .disabled(!dirty || self.saving)
                        .tooltip(if cfg!(target_os = "macos") {
                            "Save (⌘S)"
                        } else {
                            "Save (Ctrl+S)"
                        })
                        .on_click(cx.listener(|this, _, window, cx| this.save(false, window, cx))),
                )
            })
            .child(
                crate::design::button("file-editor-open-external")
                    .icon(Lucide::ExternalLink)
                    .xsmall()
                    .ghost()
                    .accessibility_label("Open in default app")
                    .tooltip("Open in default app")
                    .on_click(move |_, _, _| crate::launch::open_url(&path)),
            )
    }

    /// A notice under the toolbar: a status-tinted band with actions.
    fn notice(
        &self,
        color: Hsla,
        text: impl Into<SharedString>,
        actions: Vec<Button>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .flex_shrink_0()
            .flex_wrap()
            .gap_2()
            .mx_2()
            .mt_2()
            .px_3()
            .py_1p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(color.opacity(0.5))
            .bg(color.opacity(0.08))
            .child(div().flex_1().min_w(px(160.)).text_xs().child(text.into()))
            .children(actions)
            .into_any_element()
    }
}

impl Render for FileEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = window;
        crate::perf::count(crate::perf::Counter::CanvasRender);
        let theme = cx.theme().clone();
        let note = |text: String| super::note(text, &theme);
        let name = self
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut notices = Vec::new();
        if self.confirm_close {
            notices.push(self.notice(
                theme.warning,
                format!("Save your changes to {name} before closing?"),
                vec![
                    crate::design::button("file-editor-close-save")
                        .label("Save")
                        .xsmall()
                        .primary()
                        .on_click(cx.listener(|this, _, window, cx| {
                            let overwrite = this.conflict.is_some();
                            this.save(overwrite, window, cx)
                        })),
                    crate::design::button("file-editor-close-discard")
                        .label("Don't save")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_close = false;
                            cx.emit(FileEditorEvent::Close);
                        })),
                    crate::design::button("file-editor-close-cancel")
                        .label("Cancel")
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_close = false;
                            cx.notify();
                        })),
                ],
                cx,
            ));
        }
        if let Some(conflict) = self.conflict {
            let text = match conflict {
                Conflict::Changed => "This file changed on disk while you were editing it.",
                Conflict::Deleted => "This file was deleted while you were editing it.",
            };
            notices.push(self.notice(
                theme.warning,
                text,
                vec![
                    crate::design::button("file-editor-reload")
                        .label("Reload from disk")
                        .xsmall()
                        .secondary()
                        .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    crate::design::button("file-editor-keep")
                        .label(match conflict {
                            Conflict::Changed => "Overwrite with mine",
                            Conflict::Deleted => "Save to recreate",
                        })
                        .xsmall()
                        .ghost()
                        .on_click(cx.listener(|this, _, window, cx| this.save(true, window, cx))),
                ],
                cx,
            ));
        }
        if let Some(error) = &self.error {
            notices.push(self.notice(theme.danger, error.clone(), Vec::new(), cx));
        }
        let body = match &self.state {
            State::Loading => note(String::new()),
            State::Missing => note("This file no longer exists.".into()),
            State::Unreadable(error) => note(error.clone()),
            State::Ready => v_flex()
                .flex_1()
                .w_full()
                .min_h_0()
                .p_2()
                .child(self.editor.clone())
                .into_any_element(),
        };
        v_flex()
            .size_full()
            .flex_1()
            .min_h_0()
            .child(self.toolbar(cx))
            .children(notices)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn reads_text_and_reports_problems() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("a.rs");
        std::fs::write(&text, "fn main() {}").unwrap();
        assert_eq!(read(&text), Loaded::Text("fn main() {}".into()));
        let binary = dir.path().join("b.bin");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(read(&binary), Loaded::Unreadable(_)));
        assert_eq!(read(&dir.path().join("gone.rs")), Loaded::Missing);
        assert!(matches!(read(dir.path()), Loaded::Unreadable(_)));
    }

    #[::core::prelude::v1::test]
    fn saves_only_over_the_version_it_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.sh");
        std::fs::write(&path, "echo a\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let stamp = file_stamp(&path);
        let saved = write_if_unchanged(&path, "echo b\n", stamp).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "echo b\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755, "saving keeps the mode");
        }
        // Someone else writes; the old stamp no longer matches.
        std::fs::write(&path, "echo someone else, longer\n").unwrap();
        assert!(write_if_unchanged(&path, "echo c\n", saved).is_err());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "echo someone else, longer\n"
        );
    }

    #[::core::prelude::v1::test]
    fn reads_a_change_under_unsaved_edits_once() {
        use std::{cell::Cell, rc::Rc};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "one").unwrap();
        let mut cx = crate::workspace::test_support::plain_cx();
        let mut editor = None;
        let size = size(gpui_kit::px(600.), gpui_kit::px(400.));
        let window: AnyWindowHandle = cx
            .open_window(size, |window, cx| {
                let view = cx.new(|cx| FileEditor::new(path.clone(), window, cx));
                editor = Some(view.clone());
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            })
            .unwrap()
            .into();
        let editor = editor.unwrap();
        cx.run_until_parked();
        let edit = |cx: &mut HeadlessAppContext, text: &str| {
            cx.update_window(window, |_, window, cx| {
                editor.update(cx, |e, cx| e.preview_edit(text, window, cx))
            })
            .unwrap();
            cx.run_until_parked();
        };
        let tick = |cx: &mut HeadlessAppContext| {
            cx.advance_clock(POLL);
            cx.run_until_parked();
        };
        edit(&mut cx, "mine");
        std::fs::write(&path, "theirs").unwrap();
        tick(&mut cx);
        assert_eq!(
            cx.update(|cx| editor.read(cx).conflict),
            Some(Conflict::Changed)
        );

        let notified = Rc::new(Cell::new(0));
        let count = notified.clone();
        let _observed = cx.update(|cx| cx.observe(&editor, move |_, _| count.set(count.get() + 1)));
        for _ in 0..3 {
            tick(&mut cx);
        }
        assert_eq!(notified.get(), 0, "nothing new on disk");
        std::fs::write(&path, "theirs again").unwrap();
        tick(&mut cx);
        assert!(notified.get() > 0);

        // With the edits undone, the version on disk comes in.
        edit(&mut cx, "one");
        tick(&mut cx);
        cx.update(|cx| {
            let editor = editor.read(cx);
            assert_eq!(editor.editor.read(cx).text(cx), "theirs again");
            assert_eq!(editor.conflict, None);
        });
    }
}
