//! The canvas's Diff tool: a checkout's uncommitted changes, file by file,
//! with syntax highlighting, reloaded while it is shown.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::base::input::Rope;
use gpui_kit::component::highlighter::{HighlightTheme, SyntaxHighlighter};

use crate::code_editor::{highlight_theme, language_for_path as language};
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _, Theme, button::ButtonVariants as _, h_flex,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::diff::{self, Changes, DiffLine, FileDiff, FileStatus, LineKind};

/// How often a shown diff is reloaded.
const POLL: Duration = Duration::from_secs(2);
/// How recently the viewer must have been drawn to count as shown.
const SHOWN: Duration = Duration::from_secs(3);
/// Files with more diff lines than this aren't highlighted.
const MAX_HIGHLIGHT_LINES: usize = 5_000;
/// Files with more changed lines than this start collapsed.
const COLLAPSE_LINES: usize = 1_000;
pub const DIFF_ROW_HEIGHT: f32 = 20.;
const TAB_WIDTH: usize = 4;

/// A diff line as drawn: tabs expanded, with its syntax highlights.
#[derive(Clone)]
pub struct StyledLine {
    pub text: SharedString,
    pub styles: Vec<(Range<usize>, HighlightStyle)>,
}

/// A file ready to draw: its diff, and a [`StyledLine`] per line of each hunk.
struct PreparedFile {
    diff: FileDiff,
    lines: Vec<Vec<StyledLine>>,
}

struct Prepared {
    root: PathBuf,
    files: Vec<PreparedFile>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    File(usize),
    Hunk(usize, usize),
    Line(usize, usize, usize),
    /// Why a file's lines aren't shown.
    Note(usize),
}

pub struct DiffViewer {
    dir: PathBuf,
    /// The last load, `None` until the first one finishes.
    changes: Option<Changes>,
    /// The drawn form of the last [`Changes::Files`], once highlighted.
    /// Digits of the largest line number in `prepared`, for the gutter.
    gutter_digits: usize,
    prepared: Option<Arc<Prepared>>,
    /// Which highlight theme `prepared` was made with; another one (a light
    /// or dark switch) prepares it again.
    styled_with: Option<Arc<HighlightTheme>>,
    /// Bumped by each preparation, so a stale one is dropped.
    generation: u64,
    collapsed: HashSet<String>,
    /// Files whose initial collapse has been decided.
    seen: HashSet<String>,
    rows: Arc<Vec<Row>>,
    widest: Option<usize>,
    scroll: UniformListScrollHandle,
    /// A file to show, relative to the root or whole, once it is loaded.
    revealing: Option<PathBuf>,
    /// When the viewer was last drawn; polling pauses while it isn't.
    drawn: Option<Instant>,
    _poll: Task<()>,
    _refresh: Option<Task<()>>,
    _prepare: Option<Task<()>>,
}

impl DiffViewer {
    pub fn new(dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                let Ok((dir, root, shown)) = this.read_with(cx, |this, _| {
                    let shown = this.drawn.is_some_and(|at| at.elapsed() < SHOWN);
                    (this.dir.clone(), this.known_root(), shown)
                }) else {
                    break;
                };
                if first || shown {
                    let changes = cx
                        .background_executor()
                        .spawn(async move { diff::load_in(&dir, root) })
                        .await;
                    if this.update(cx, |this, cx| this.apply(changes, cx)).is_err() {
                        break;
                    }
                    first = false;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        Self {
            dir,
            changes: None,
            prepared: None,
            gutter_digits: 1,
            styled_with: None,
            generation: 0,
            collapsed: HashSet::new(),
            seen: HashSet::new(),
            rows: Arc::new(Vec::new()),
            widest: None,
            scroll: UniformListScrollHandle::new(),
            revealing: None,
            drawn: None,
            _poll: poll,
            _refresh: None,
            _prepare: None,
        }
    }

    /// The paths of the files shown, in order.
    #[cfg(test)]
    pub fn file_paths(&self) -> Vec<String> {
        self.prepared
            .iter()
            .flat_map(|p| p.files.iter().map(|f| f.diff.path.clone()))
            .collect()
    }

    /// The checkout's root, once a load found it.
    fn known_root(&self) -> Option<PathBuf> {
        match &self.changes {
            Some(Changes::Files { root, .. }) => Some(root.clone()),
            _ => None,
        }
    }

    /// Loads the changes now.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (dir, root) = (self.dir.clone(), self.known_root());
        self._refresh = Some(cx.spawn(async move |this, cx| {
            let changes = cx
                .background_executor()
                .spawn(async move { diff::load_in(&dir, root) })
                .await;
            this.update(cx, |this, cx| this.apply(changes, cx)).ok();
        }));
    }

    /// Takes a load's result, preparing it to draw when it changed.
    fn apply(&mut self, changes: Changes, cx: &mut Context<Self>) {
        if self.changes.as_ref() == Some(&changes) {
            return;
        }
        self.changes = Some(changes);
        self.prepare(cx);
        cx.notify();
    }

    /// Highlights the loaded files in the background.
    fn prepare(&mut self, cx: &mut Context<Self>) {
        let Some(Changes::Files { root, files }) = self.changes.clone() else {
            self.prepared = None;
            self.rows = Arc::new(Vec::new());
            return;
        };
        let theme = highlight_theme(cx);
        self.styled_with = Some(theme.clone());
        self.generation += 1;
        let generation = self.generation;
        self._prepare = Some(cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let files = files
                        .into_iter()
                        .map(|diff| {
                            let lines = style_lines(&diff, &theme);
                            PreparedFile { diff, lines }
                        })
                        .collect();
                    Prepared { root, files }
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.show(prepared);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn show(&mut self, prepared: Prepared) {
        for file in &prepared.files {
            let path = &file.diff.path;
            if self.seen.insert(path.clone())
                && (file.diff.binary
                    || file.diff.note.is_some()
                    || file.diff.additions + file.diff.deletions > COLLAPSE_LINES)
            {
                self.collapsed.insert(path.clone());
            }
        }
        // Rows ask on every draw; the files only change here.
        self.gutter_digits = prepared
            .files
            .iter()
            .flat_map(|f| f.diff.hunks.iter().flat_map(|h| h.lines.iter()))
            .flat_map(|l| [l.old, l.new])
            .flatten()
            .max()
            .unwrap_or(1)
            .to_string()
            .len();
        self.prepared = Some(Arc::new(prepared));
        self.rebuild_rows();
        self.reveal_pending();
    }

    /// Unfolds the changes of the file at `path` and scrolls to them, after
    /// a fresh load when they aren't there yet.
    pub fn reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.revealing = Some(path);
        self.reveal_pending();
        if self.revealing.is_some() {
            self.refresh(cx);
        }
        cx.notify();
    }

    fn reveal_pending(&mut self) {
        let (Some(path), Some(prepared)) = (&self.revealing, &self.prepared) else {
            return;
        };
        let Some(f) = prepared
            .files
            .iter()
            .position(|file| prepared.root.join(&file.diff.path) == prepared.root.join(path))
        else {
            return;
        };
        let name = prepared.files[f].diff.path.clone();
        self.revealing = None;
        if self.collapsed.remove(&name) {
            self.rebuild_rows();
        }
        if let Some(row) = self.rows.iter().position(|row| *row == Row::File(f)) {
            self.scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
        }
    }

    fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.collapsed.remove(path) {
            self.collapsed.insert(path.to_string());
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        let Some(prepared) = &self.prepared else {
            self.rows = Arc::new(Vec::new());
            self.widest = None;
            return;
        };
        let (rows, widest) = rows(prepared, &self.collapsed);
        self.rows = Arc::new(rows);
        self.widest = widest;
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let summary = self.prepared.as_ref().map(|p| {
            let files = p.files.len();
            let (added, removed) = p.files.iter().fold((0, 0), |(a, d), f| {
                (a + f.diff.additions, d + f.diff.deletions)
            });
            h_flex()
                .flex_shrink_0()
                .gap_1p5()
                .text_xs()
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(crate::text::count(files, "file", "files")),
                )
                .child(div().text_color(theme.success).child(format!("+{added}")))
                .child(div().text_color(theme.danger).child(format!("−{removed}")))
        });
        let root = match &self.prepared {
            Some(p) => p.root.clone(),
            None => self.dir.clone(),
        };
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
                    .child(root.to_string_lossy().into_owned()),
            )
            .children(summary)
            .child(
                crate::design::button("diff-refresh")
                    .icon(Lucide::RefreshCw)
                    .xsmall()
                    .ghost()
                    .accessibility_label("Refresh")
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (Some(prepared), rows) = (self.prepared.clone(), self.rows.clone()) else {
            return Vec::new();
        };
        let theme = cx.theme().clone();
        // Wide enough for the largest line number of either side.
        let gutter = gutter_width(self.gutter_digits, &theme);
        rows[range]
            .iter()
            .map(|row| match *row {
                Row::File(f) => {
                    let file = &prepared.files[f].diff;
                    let collapsed = self.collapsed.contains(&file.path);
                    let path = file.path.clone();
                    let (status, color) = match file.status {
                        FileStatus::Added | FileStatus::Untracked => {
                            (file.status.letter(), theme.success)
                        }
                        FileStatus::Deleted => (file.status.letter(), theme.danger),
                        _ => (file.status.letter(), theme.warning),
                    };
                    let name = match &file.old_path {
                        Some(old) => format!("{old} → {}", file.path),
                        None => file.path.clone(),
                    };
                    let open = (file.status != FileStatus::Deleted).then(|| {
                        let full = prepared.root.join(&file.path);
                        crate::design::compact_button(("diff-open", f))
                            .icon(Lucide::ExternalLink)
                            .ghost()
                            .accessibility_label("Open in default app")
                            .tooltip("Open in default app")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                crate::launch::open_url(&full);
                            })
                    });
                    h_flex()
                        .id(("diff-file", f))
                        .h(px(DIFF_ROW_HEIGHT))
                        .w_full()
                        .gap_2()
                        .px_2()
                        .bg(theme.secondary)
                        .border_t_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .child(
                            gpui_kit::component::Icon::new(if collapsed {
                                Lucide::ChevronRight
                            } else {
                                Lucide::ChevronDown
                            })
                            .xsmall()
                            .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_semibold()
                                .text_color(color)
                                .child(status),
                        )
                        .child(div().text_sm().font_medium().child(name))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.success)
                                .child(format!("+{}", file.additions)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.danger)
                                .child(format!("−{}", file.deletions)),
                        )
                        .children(open)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(&path, cx)))
                        .into_any_element()
                }
                Row::Hunk(f, h) => h_flex()
                    .h(px(DIFF_ROW_HEIGHT))
                    .w_full()
                    .pl(gutter * 2. + px(8.))
                    .bg(theme.muted)
                    .whitespace_nowrap()
                    .text_color(theme.muted_foreground)
                    .font_family(theme.mono_font_family.clone())
                    .text_size(theme.mono_font_size)
                    .child(prepared.files[f].diff.hunks[h].header.clone())
                    .into_any_element(),
                Row::Line(f, h, l) => {
                    let file = &prepared.files[f];
                    let line = &file.diff.hunks[h].lines[l];
                    let styled = &file.lines[h][l];
                    line_row(line, styled, Some(gutter), Vec::new(), &theme).into_any_element()
                }
                Row::Note(f) => {
                    let file = &prepared.files[f].diff;
                    let note = match (&file.note, file.binary) {
                        (Some(note), _) => note.clone(),
                        (None, true) => "Binary file".to_string(),
                        (None, false) => "No changes to the contents".to_string(),
                    };
                    h_flex()
                        .h(px(DIFF_ROW_HEIGHT))
                        .w_full()
                        .pl(gutter * 2. + px(8.))
                        .whitespace_nowrap()
                        .text_xs()
                        .italic()
                        .text_color(theme.muted_foreground)
                        .child(note)
                        .into_any_element()
                }
            })
            .collect()
    }
}

impl Render for DiffViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        self.drawn = Some(Instant::now());
        // A light or dark switch changes the highlight colors.
        if self
            .styled_with
            .as_ref()
            .is_some_and(|theme| !Arc::ptr_eq(theme, &highlight_theme(cx)))
        {
            self.prepare(cx);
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
        let body = match (&self.changes, &self.prepared) {
            (None, _) => note(String::new()),
            (Some(Changes::NotARepo), _) => note("This folder isn't a git repository.".into()),
            (Some(Changes::Failed(error)), _) => note(error.clone()),
            (Some(Changes::Files { .. }), None) => note(String::new()),
            (Some(Changes::Files { .. }), Some(prepared)) if prepared.files.is_empty() => {
                note("No uncommitted changes".into())
            }
            (Some(Changes::Files { .. }), Some(_)) => div()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list(
                        "diff-rows",
                        self.rows.len(),
                        cx.processor(Self::render_rows),
                    )
                    .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                    .with_width_from_item(self.widest)
                    .track_scroll(&self.scroll)
                    .size_full()
                    .pb_4(),
                )
                .into_any_element(),
        };
        // Sized to the canvas: the list below takes its height from here
        // and would otherwise collapse to nothing.
        v_flex()
            .size_full()
            .flex_1()
            .min_h_0()
            .child(self.toolbar(cx))
            .child(body)
    }
}

/// The rows of `prepared` with `collapsed` files folded, and the widest one.
fn rows(prepared: &Prepared, collapsed: &HashSet<String>) -> (Vec<Row>, Option<usize>) {
    let mut rows = Vec::new();
    let mut widest = (0, None);
    let mut measure = |rows: &Vec<Row>, width: usize| {
        if width > widest.0 {
            widest = (width, Some(rows.len() - 1));
        }
    };
    for (f, file) in prepared.files.iter().enumerate() {
        let diff = &file.diff;
        rows.push(Row::File(f));
        let name = diff.path.len() + diff.old_path.as_ref().map_or(0, |p| p.len() + 3);
        // Header text is proportional and smaller; count it a little narrower.
        measure(&rows, name + 24);
        if collapsed.contains(&diff.path) {
            continue;
        }
        if diff.hunks.is_empty() {
            rows.push(Row::Note(f));
            continue;
        }
        for (h, hunk) in diff.hunks.iter().enumerate() {
            rows.push(Row::Hunk(f, h));
            measure(&rows, hunk.header.len() + 12);
            for l in 0..hunk.lines.len() {
                rows.push(Row::Line(f, h, l));
                measure(&rows, file.lines[h][l].text.len() + 16);
            }
        }
    }
    (rows, widest.1)
}

/// The width of a column of line numbers with up to `digits` digits.
pub fn gutter_width(digits: usize, theme: &Theme) -> Pixels {
    px(digits as f32 * f32::from(theme.mono_font_size) * 0.62 + 12.)
}

/// A line of a diff: its numbers in both files (none without a `gutter`),
/// its sign and its text, with `marks` tinted over the syntax colors.
pub fn line_row(
    line: &DiffLine,
    styled: &StyledLine,
    gutter: Option<Pixels>,
    marks: Vec<(Range<usize>, HighlightStyle)>,
    theme: &Theme,
) -> Div {
    let (sign, sign_color, bg) = match line.kind {
        LineKind::Added => ("+", theme.success, Some(theme.success.opacity(0.12))),
        LineKind::Removed => ("−", theme.danger, Some(theme.danger.opacity(0.12))),
        LineKind::Context | LineKind::NoNewline => (" ", theme.muted_foreground, None),
    };
    let number = |n: Option<u32>, gutter: Pixels| {
        div()
            .flex_shrink_0()
            .w(gutter)
            .pr_2()
            .text_right()
            .text_color(theme.muted_foreground)
            .children(n.map(|n| n.to_string()))
    };
    let text = if line.kind == LineKind::NoNewline {
        div()
            .italic()
            .text_color(theme.muted_foreground)
            .child(styled.text.clone())
            .into_any_element()
    } else if marks.is_empty() {
        StyledText::new(styled.text.clone())
            .with_highlights(styled.styles.iter().cloned())
            .into_any_element()
    } else {
        StyledText::new(styled.text.clone())
            .with_highlights(combine_highlights(styled.styles.iter().cloned(), marks))
            .into_any_element()
    };
    h_flex()
        .h(px(DIFF_ROW_HEIGHT))
        .w_full()
        .whitespace_nowrap()
        .font_family(theme.mono_font_family.clone())
        .text_size(theme.mono_font_size)
        .when_some(bg, |row, bg| row.bg(bg))
        .when_some(gutter, |row, gutter| {
            row.child(number(line.old, gutter))
                .child(number(line.new, gutter))
        })
        .when(gutter.is_none(), |row| row.pl_2p5())
        .child(
            div()
                .flex_shrink_0()
                .w(px(16.))
                .text_color(sign_color)
                .child(sign),
        )
        .child(div().flex_shrink_0().pr_4().child(text))
}

/// The drawn lines of `diff`'s hunks, highlighted when its language is known.
pub fn style_lines(diff: &FileDiff, theme: &HighlightTheme) -> Vec<Vec<StyledLine>> {
    let mut lines: Vec<Vec<StyledLine>> = diff
        .hunks
        .iter()
        .map(|hunk| {
            hunk.lines
                .iter()
                .map(|line| StyledLine {
                    text: expand_tabs(&line.text).into(),
                    styles: Vec::new(),
                })
                .collect()
        })
        .collect();
    let Some(language) = language(&diff.path) else {
        return lines;
    };
    if diff.binary || diff.line_count() > MAX_HIGHLIGHT_LINES {
        return lines;
    }
    // Each side is highlighted as one text: the old one of context and removed
    // lines, the new one of context and added lines. Context lines take the
    // new side's styles.
    let mut old = String::new();
    let mut new = String::new();
    let mut at: Vec<(usize, usize, bool, usize)> = Vec::new();
    for (h, hunk) in diff.hunks.iter().enumerate() {
        for (l, line) in hunk.lines.iter().enumerate() {
            let text = &lines[h][l].text;
            let push = |side: &mut String| {
                let start = side.len();
                side.push_str(text);
                side.push('\n');
                start
            };
            match line.kind {
                LineKind::Context => {
                    push(&mut old);
                    at.push((h, l, true, push(&mut new)));
                }
                LineKind::Added => at.push((h, l, true, push(&mut new))),
                LineKind::Removed => at.push((h, l, false, push(&mut old))),
                LineKind::NoNewline => {}
            }
        }
    }
    let highlight = |text: &str| {
        let mut highlighter = SyntaxHighlighter::new(&language);
        highlighter.update(None, &Rope::from_str(text), None);
        highlighter
    };
    let (old, new) = (highlight(&old), highlight(&new));
    for (h, l, is_new, start) in at {
        let line = &mut lines[h][l];
        let range = start..start + line.text.len();
        if range.is_empty() {
            continue;
        }
        let highlighter = if is_new { &new } else { &old };
        line.styles = highlighter
            .styles(&range, theme)
            .into_iter()
            .filter(|(r, style)| !r.is_empty() && *style != HighlightStyle::default())
            .map(|(r, style)| (r.start - start..r.end - start, style))
            .collect();
    }
    lines
}

fn expand_tabs(text: &str) -> String {
    if !text.contains('\t') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut column = 0;
    for c in text.chars() {
        if c == '\t' {
            let spaces = TAB_WIDTH - column % TAB_WIDTH;
            out.extend(std::iter::repeat_n(' ', spaces));
            column += spaces;
        } else {
            out.push(c);
            column += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn expands_tabs_to_columns() {
        assert_eq!(expand_tabs("a\tb"), "a   b");
        assert_eq!(expand_tabs("\t\tx"), "        x");
        assert_eq!(expand_tabs("abcd\te"), "abcd    e");
    }
}
