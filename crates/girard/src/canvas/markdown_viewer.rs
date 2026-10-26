//! The canvas's Markdown tool: one file, rendered, and reloaded while it is
//! shown whenever it changes on disk.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, button::ButtonVariants as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::file_editor::{FileEditor, FileEditorEvent};

/// Largest file the viewer reads, in bytes.
pub const MAX_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// How often a shown file is checked for changes.
const POLL: Duration = Duration::from_secs(1);
/// How recently the viewer must have been drawn to count as shown.
const SHOWN: Duration = Duration::from_secs(2);

/// Extensions rendered as Markdown; anything else shows as code.
const MARKDOWN_EXTENSIONS: [&str; 6] = ["md", "markdown", "mdown", "mkd", "mkdn", "mdx"];
/// Extensions shown as a picture.
const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp"];

/// Whether the viewer renders `path`: a Markdown document or a picture.
/// Other files open in the editor.
pub fn renders(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    MARKDOWN_EXTENSIONS.contains(&extension.as_str())
        || IMAGE_EXTENSIONS.contains(&extension.as_str())
}

#[derive(Clone, Debug, PartialEq)]
enum Content {
    Loading,
    Text(SharedString),
    Missing,
    Unreadable(String),
}

/// When and how big the file was when read; a change in either reloads it.
type Stamp = Option<(SystemTime, u64)>;

pub struct MarkdownViewer {
    path: PathBuf,
    content: Content,
    stamp: Stamp,
    /// The file's source in the editor, once "Edit source" was pressed.
    source: Option<(Entity<FileEditor>, Subscription)>,
    /// The source is on show rather than the rendered file.
    editing: bool,
    /// When the viewer was last drawn; polling pauses while it isn't.
    drawn: Option<Instant>,
    _poll: Task<()>,
}

impl MarkdownViewer {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                let Ok((path, stamp, shown)) = this.read_with(cx, |this, _| {
                    let shown = this.drawn.is_some_and(|at| at.elapsed() < SHOWN);
                    (this.path.clone(), this.stamp, shown)
                }) else {
                    break;
                };
                if first || shown {
                    let loaded = cx
                        .background_executor()
                        .spawn(async move {
                            let now = file_stamp(&path);
                            (now != stamp || first).then(|| (now, read(&path)))
                        })
                        .await;
                    if let Some((stamp, content)) = loaded {
                        let updated = this.update(cx, |this, cx| {
                            this.stamp = stamp;
                            if this.content != content {
                                this.content = content;
                                cx.notify();
                            }
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                    first = false;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        Self {
            path,
            content: Content::Loading,
            stamp: None,
            source: None,
            editing: false,
            drawn: None,
            _poll: poll,
        }
    }

    /// Whether the file has a text source to edit: not a raster picture.
    fn editable(&self) -> bool {
        let extension = self
            .path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        MARKDOWN_EXTENSIONS.contains(&extension.as_str()) || extension == "svg"
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.source
            .as_ref()
            .is_some_and(|(source, _)| source.read(cx).is_dirty(cx))
    }

    /// Asks before closing over unsaved source edits; emits
    /// [`FileEditorEvent::Close`] once the tab may close.
    pub fn request_close(&mut self, cx: &mut Context<Self>) {
        match &self.source {
            Some((source, _)) if source.read(cx).is_dirty(cx) => {
                self.editing = true;
                source.update(cx, |source, cx| source.request_close(cx));
                cx.notify();
            }
            _ => cx.emit(FileEditorEvent::Close),
        }
    }

    fn toggle_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = !self.editing;
        if self.editing && self.source.is_none() {
            let path = self.path.clone();
            let source = cx.new(|cx| FileEditor::new(path, window, cx));
            let subscription = cx.subscribe(&source, |_, _, event: &FileEditorEvent, cx| {
                let FileEditorEvent::Close = event;
                cx.emit(FileEditorEvent::Close);
            });
            self.source = Some((source, subscription));
        }
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let path = self.path.clone();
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
            .when(self.editable(), |this| {
                this.child(
                    crate::design::button("markdown-edit-source")
                        .icon(if self.editing {
                            Lucide::Eye
                        } else {
                            Lucide::Pencil
                        })
                        .label(if self.editing {
                            "Preview"
                        } else {
                            "Edit source"
                        })
                        .xsmall()
                        .ghost()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_source(window, cx)),
                        ),
                )
            })
            .child(
                crate::design::button("markdown-open-external")
                    .icon(Lucide::ExternalLink)
                    .xsmall()
                    .ghost()
                    .accessibility_label("Open in default app")
                    .tooltip("Open in default app")
                    .on_click(move |_, _, _| crate::launch::open_url(&path)),
            )
    }
}

impl Render for MarkdownViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        self.drawn = Some(Instant::now());
        if self.editing
            && let Some((source, _)) = &self.source
        {
            // The editor brings its own toolbar; this one switches back.
            return v_flex()
                .size_full()
                .flex_1()
                .min_h_0()
                .child(self.toolbar(cx))
                .child(source.clone())
                .into_any_element();
        }
        let theme = cx.theme();
        let note = |text: String| {
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element()
        };
        let body = match &self.content {
            Content::Loading => note(String::new()),
            Content::Missing => note("This file no longer exists.".into()),
            Content::Unreadable(error) => note(error.clone()),
            Content::Text(text) => {
                let folder = self.path.parent().unwrap_or(Path::new("/"));
                div()
                    .flex_1()
                    .min_h_0()
                    .text_sm()
                    // Ahead of the text view, which would copy plain text.
                    .capture_action(|_: &gpui_kit::base::input::Copy, window, cx| {
                        if crate::rich_copy::copy_selection(&[], window, cx) {
                            cx.stop_propagation();
                        }
                    })
                    .child(
                        crate::markdown::markdown(
                            SharedString::from(format!(
                                "canvas-markdown-{}",
                                self.path.to_string_lossy()
                            )),
                            text.clone(),
                            folder,
                        )
                        .scrollable(true)
                        .size_full()
                        .px_4()
                        .py_3(),
                    )
                    .into_any_element()
            }
        };
        // Sized to the canvas: the scrolling text view below takes its
        // height from here and would otherwise collapse to nothing.
        v_flex()
            .size_full()
            .flex_1()
            .min_h_0()
            .child(self.toolbar(cx))
            .child(body)
            .into_any_element()
    }
}

impl EventEmitter<FileEditorEvent> for MarkdownViewer {}

fn file_stamp(path: &Path) -> Stamp {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

fn read(path: &Path) -> Content {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Content::Missing,
        Err(e) => return Content::Unreadable(format!("Couldn't read this file: {e}")),
    };
    if !meta.is_file() {
        return Content::Unreadable("This isn't a file.".into());
    }
    if let Some(image) = as_image(path) {
        return Content::Text(image.into());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Content::Unreadable("This file is larger than 5 MB.".into());
    }
    match std::fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Content::Text(as_markdown(path, text).into()),
            Err(_) => Content::Unreadable("This file isn't text.".into()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Content::Missing,
        Err(e) => Content::Unreadable(format!("Couldn't read this file: {e}")),
    }
}

/// A picture as Markdown showing it, its path relative to its folder.
fn as_image(path: &Path) -> Option<String> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if !IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    let name = path.file_name()?.to_string_lossy();
    Some(format!("![{name}](<{name}>)\n"))
}

/// Markdown files as they are; anything else as a code block in the language
/// its extension names.
fn as_markdown(path: &Path, text: String) -> String {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if MARKDOWN_EXTENSIONS.contains(&extension.as_str()) {
        return text;
    }
    // A fence longer than any run of backticks in the file.
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{extension}\n{text}\n{fence}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn wraps_other_files_in_code_blocks() {
        assert_eq!(as_markdown(Path::new("a.md"), "# A".into()), "# A");
        assert_eq!(as_markdown(Path::new("a.MD"), "# A".into()), "# A");
        assert_eq!(
            as_markdown(Path::new("main.rs"), "fn main() {}".into()),
            "```rs\nfn main() {}\n```\n"
        );
        assert_eq!(
            as_markdown(Path::new("notes"), "a ```` b".into()),
            "`````\na ```` b\n`````\n"
        );
    }

    #[::core::prelude::v1::test]
    fn shows_pictures_as_images() {
        let dir = tempfile::tempdir().unwrap();
        let picture = dir.path().join("Logo 1.PNG");
        std::fs::write(&picture, [0x89, b'P', b'N', b'G']).unwrap();
        assert_eq!(
            read(&picture),
            Content::Text("![Logo 1.PNG](<Logo 1.PNG>)\n".into())
        );
        assert_eq!(as_image(Path::new("a.rs")), None);
    }

    #[::core::prelude::v1::test]
    fn reads_text_and_reports_problems() {
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("a.md");
        std::fs::write(&text, "# Hi").unwrap();
        assert_eq!(read(&text), Content::Text("# Hi".into()));
        let binary = dir.path().join("b.md");
        std::fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();
        assert!(matches!(read(&binary), Content::Unreadable(_)));
        assert_eq!(read(&dir.path().join("gone.md")), Content::Missing);
        assert!(matches!(read(dir.path()), Content::Unreadable(_)));
    }
}
