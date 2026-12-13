//! A file named in a reply or a tool row. Hovering its path shows the lines
//! it points at, with what can be done with the file; a click opens it.

use crate::design::px;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::TextSelection;
use gpui_kit::component::hover_card::HoverCard;

use super::*;
use crate::canvas::diff::{DiffLine, FileDiff, FileStatus, Hunk, LineKind};
use crate::canvas::diff_viewer::{
    DIFF_ROW_HEIGHT, StyledLine, gutter_width, line_row, style_lines,
};
use crate::edit_diff::display_path;
use crate::file_index;
use crate::file_ref::FileRef;
use crate::session::SessionEvent;

/// Lines shown before and after the one pointed at.
const AROUND: usize = 2;
/// Larger files are named without their lines.
const MAX_SIZE: u64 = 4 * 1024 * 1024;

type Then = Box<dyn FnOnce(Option<&Found>, &mut App)>;

/// What's known of a path under the pointer.
#[derive(Default)]
pub(crate) struct Peek {
    found: Option<Rc<Found>>,
    /// What a click waits for. Kept apart from the look itself, which a hover
    /// may start over.
    then: Option<Then>,
    _looking: Option<Task<()>>,
}

struct Found {
    path: PathBuf,
    line: Option<u32>,
    lines: Vec<(DiffLine, StyledLine)>,
}

/// The file `file` names for someone working in `cwd`.
async fn find(
    file: &FileRef,
    cwd: &Path,
    index: impl Future<Output = Option<std::sync::Arc<file_index::FileIndex>>>,
) -> Option<PathBuf> {
    let path = match file.path.strip_prefix("~/") {
        Some(rest) => dirs::home_dir()?.join(rest),
        None => cwd.join(&file.path),
    };
    if path.is_file() {
        return Some(path);
    }
    if Path::new(&file.path).is_absolute() {
        return None;
    }
    let path = cwd.join(index.await?.resolve(&file.path)?);
    path.is_file().then_some(path)
}

/// The lines of `path` around `line`, or its first ones.
fn read_lines(
    path: &Path,
    line: Option<u32>,
    theme: &gpui_kit::component::highlighter::HighlightTheme,
) -> Vec<(DiffLine, StyledLine)> {
    let small = std::fs::metadata(path).is_ok_and(|m| m.len() <= MAX_SIZE);
    let Some(text) = small.then(|| std::fs::read(path).ok()).flatten() else {
        return Vec::new();
    };
    let Ok(text) = String::from_utf8(text) else {
        return Vec::new();
    };
    let count = text.lines().count();
    let at = line.map_or(0, |line| (line as usize - 1).min(count.saturating_sub(1)));
    let first = at
        .saturating_sub(AROUND)
        .min(count.saturating_sub(2 * AROUND + 1));
    let lines = text.lines().enumerate().skip(first).take(2 * AROUND + 1);
    let mut diff = FileDiff::new(path.display().to_string(), FileStatus::Modified);
    diff.hunks.push(Hunk {
        header: String::new(),
        lines: lines
            .map(|(n, text)| DiffLine {
                kind: LineKind::Context,
                old: None,
                new: Some(n as u32 + 1),
                text: text.to_string(),
            })
            .collect(),
    });
    let styled = style_lines(&diff, theme).pop().unwrap_or_default();
    let lines = diff.hunks.pop().map(|hunk| hunk.lines).unwrap_or_default();
    lines.into_iter().zip(styled).collect()
}

impl Peek {
    /// Looks the file up, again if it was before: it may have changed.
    fn look(&mut self, file: &FileRef, cwd: &Path, cx: &mut Context<Self>) {
        let index = file_index::hub(cx).update(cx, |indexes, cx| indexes.load(cwd, cx));
        let (file, cwd) = (file.clone(), cwd.to_path_buf());
        let theme = crate::code_editor::highlight_theme(cx);
        let looking = cx.background_spawn(async move {
            let path = find(&file, &cwd, index).await?;
            let lines = read_lines(&path, file.line, &theme);
            Some(Found {
                path,
                line: file.line,
                lines,
            })
        });
        self._looking = Some(cx.spawn(async move |this, cx| {
            let found = looking.await;
            this.update(cx, |this, cx| {
                this.found = found.map(Rc::new);
                if let Some(then) = this.then.take() {
                    then(this.found.as_deref(), cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }
}

/// Text that names a file, as it's drawn at rest.
pub(crate) struct PathText {
    pub file: FileRef,
    pub cwd: PathBuf,
    pub session: WeakEntity<Session>,
    /// The link it is, which opens as links do when it isn't a file here.
    pub link: Option<SharedString>,
}

impl PathText {
    /// `text`, drawn by `draw` once told whether the file is there, with the
    /// card and the click. `id` has to be unique in its view.
    pub(crate) fn render(
        self,
        id: SharedString,
        draw: impl FnOnce(bool, Stateful<Div>) -> Stateful<Div>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let peek = window.use_keyed_state(id.clone(), cx, |_, _| Peek::default());
        let found = peek.read(cx).found.clone();
        let Self {
            file,
            cwd,
            session,
            link,
        } = self;
        let look = {
            let (peek, file, cwd) = (peek.clone(), file.clone(), cwd.clone());
            move |hovered: &bool, _: &mut Window, cx: &mut App| {
                if *hovered {
                    peek.update(cx, |peek, cx| peek.look(&file, &cwd, cx));
                }
            }
        };
        let trigger = div()
            .id(SharedString::from(format!("{id}-path")))
            .when_some(found.clone(), |d, found| {
                let session = session.clone();
                d.cursor_pointer().on_click(move |_, window, cx| {
                    TextSelection::end(window, cx);
                    cx.stop_propagation();
                    open(&session, &found, cx);
                })
            })
            .when_some(link.filter(|_| found.is_none()), |d, link| {
                let (peek, file) = (peek.clone(), file.clone());
                let (cwd, session) = (cwd.clone(), session.clone());
                d.cursor_pointer().on_click(move |_, window, cx| {
                    TextSelection::end(window, cx);
                    cx.stop_propagation();
                    let (link, dir, session) = (link.clone(), cwd.clone(), session.clone());
                    let then = move |found: Option<&Found>, cx: &mut App| match found {
                        Some(found) => open(&session, found, cx),
                        None => crate::markdown::open_link(&link, &dir, cx),
                    };
                    peek.update(cx, |peek, cx| {
                        peek.then = Some(Box::new(then));
                        peek.look(&file, &cwd, cx);
                    });
                })
            })
            .on_hover(look);
        let trigger = draw(found.is_some(), trigger);
        #[cfg(test)]
        let trigger = trigger.test_support();
        HoverCard::new(id)
            .anchor(Anchor::TopLeft)
            .open_delay(Duration::from_millis(350))
            .close_delay(Duration::from_millis(200))
            // Not a file after all: an empty card doesn't show.
            .appearance(found.is_some())
            .w(match found {
                Some(_) => px(420.),
                None => px(0.),
            })
            .p_0()
            .trigger(trigger)
            .content(move |_, _, cx| match &found {
                Some(found) => card(found, &cwd, &session, cx),
                None => Empty.into_any_element(),
            })
            .into_any_element()
    }
}

fn open(session: &WeakEntity<Session>, found: &Found, cx: &mut App) {
    let (path, line) = (found.path.clone(), found.line);
    session
        .update(cx, |_, cx| cx.emit(SessionEvent::OpenFile { path, line }))
        .ok();
}

fn card(found: &Rc<Found>, cwd: &Path, session: &WeakEntity<Session>, cx: &mut App) -> AnyElement {
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let full = found.path.display().to_string();
    let shown = display_path(&full, cwd).to_string();
    let last = found.lines.last().and_then(|(line, _)| line.new);
    let gutter = gutter_width(last.unwrap_or(1).to_string().len(), &theme);
    let rows = found.lines.iter().map(|(line, styled)| {
        line_row(line, styled, Some(gutter), Vec::new(), &theme)
            .h(px(DIFF_ROW_HEIGHT))
            .when(found.line.is_some() && line.new == found.line, |row| {
                row.bg(brand.accent_soft)
            })
    });
    v_flex()
        .w_full()
        .text_color(theme.popover_foreground)
        .child(
            h_flex()
                .h(px(36.))
                .pl_3()
                .pr_2()
                .gap_1()
                .child(
                    Icon::new(Lucide::File)
                        .xsmall()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .px_1()
                        .text_xs()
                        .font_medium()
                        .font_family(theme.mono_font_family.clone())
                        .child(shown),
                )
                .child(design::compact_button("peek-open").label("Open").on_click({
                    let (session, found) = (session.clone(), found.clone());
                    move |_, _, cx| open(&session, &found, cx)
                }))
                .child(
                    design::compact_button("peek-attach")
                        .ghost()
                        .icon(Lucide::Paperclip)
                        .tooltip("Attach to message")
                        .on_click({
                            let (session, path) = (session.clone(), found.path.clone());
                            move |_, _, cx| {
                                let path = path.clone();
                                session
                                    .update(cx, |_, cx| cx.emit(SessionEvent::AttachFile { path }))
                                    .ok();
                            }
                        }),
                )
                .child(
                    Clipboard::new("peek-copy")
                        .tooltip("Copy path")
                        .value(SharedString::from(full)),
                ),
        )
        .when(!found.lines.is_empty(), |d| {
            d.child(
                v_flex()
                    .w_full()
                    .py_1()
                    .overflow_hidden()
                    .border_t_1()
                    .border_color(theme.border)
                    .children(rows),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn reads_the_lines_around() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("a.txt");
        let text: String = (1..=9).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&path, text).unwrap();
        let theme = gpui_kit::component::highlighter::HighlightTheme::default_light();
        let numbers = |line| {
            read_lines(&path, line, &theme)
                .iter()
                .map(|(line, _)| line.new.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(numbers(None), [1, 2, 3, 4, 5]);
        assert_eq!(numbers(Some(1)), [1, 2, 3, 4, 5]);
        assert_eq!(numbers(Some(6)), [4, 5, 6, 7, 8]);
        assert_eq!(numbers(Some(9)), [5, 6, 7, 8, 9]);
        assert_eq!(numbers(Some(900)), [5, 6, 7, 8, 9], "the file got shorter");
        std::fs::write(&path, [0xff, 0xfe, 0]).unwrap();
        assert!(numbers(None).is_empty());
    }
}
