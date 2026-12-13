//! An edit's files on a permission card or in an opened tool row: a line
//! each with what it adds and removes, which unfolds to the change.

use crate::design::px;
use std::rc::Rc;

use super::*;
use crate::canvas::diff::LineKind;
use crate::canvas::diff_viewer::{DIFF_ROW_HEIGHT, gutter_width, line_row};
use crate::edit_diff::{FilePreview, display_path};
use crate::session::{EditSearch, SessionEvent};

/// The files row `ix` edits. `pending` while the edit isn't made yet, so
/// the Diff tab doesn't have it.
pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    paths: Vec<String>,
    pending: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let preview = session.update(cx, |s, cx| s.edit_preview(ix, cx));
    let search = session.read(cx).edit_search(ix).map(Rc::new);
    // Matches number through the row in the order its text is searched.
    let mut before = 0;
    let mut files = Vec::with_capacity(paths.len());
    for (f, path) in paths.iter().enumerate() {
        let file = preview.as_ref().and_then(|files| files.get(f));
        files.push(render_file(
            session,
            (ix, f),
            path,
            file,
            pending,
            search.clone().map(|search| (search, before)),
            window,
            cx,
        ));
        if let (Some(search), Some(file)) = (&search, file) {
            before += search.matches(path).len();
            before += file
                .diff
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .map(|line| search.matches(&line.text).len())
                .sum::<usize>();
        }
    }
    v_flex().w_full().gap_1().children(files).into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_file(
    session: &Entity<Session>,
    key: (usize, usize),
    path: &str,
    file: Option<&FilePreview>,
    pending: bool,
    search: Option<(Rc<EditSearch>, usize)>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let id = SharedString::from(format!("edit-{}-{}", key.0, key.1));
    let s = session.read(cx);
    let open = s.edit_open(key) && file.is_some();
    let shown = display_path(path, &s.record.cwd).to_string();
    let toggle = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.toggle_edit(key, cx));
        }
    };
    let name = match &search {
        // The path is searched whole, though only its end may show.
        Some((search, first)) => {
            let left_out = path.len() - shown.len();
            let marks = search_marks(search, *first, path, cx)
                .into_iter()
                .filter(|(range, _)| range.end > left_out)
                .map(|(range, style)| {
                    (
                        range.start.saturating_sub(left_out)..range.end - left_out,
                        style,
                    )
                })
                .collect::<Vec<_>>();
            StyledText::new(shown).with_highlights(marks)
        }
        None => StyledText::new(shown),
    };
    let count = |n: usize, sign: &str, color: Hsla| {
        div()
            .flex_shrink_0()
            .text_xs()
            .text_color(color)
            .child(format!("{sign}{n}"))
    };
    let chevron = crate::motion::chevron(id.clone(), open, window, cx);
    let body = crate::motion::reveal(
        SharedString::from(format!("{id}-body")),
        open,
        window,
        cx,
        |_, cx| match file {
            Some(file) => change(session, key, path, file, pending, search, cx),
            None => div().into_any_element(),
        },
    );
    v_flex()
        .w_full()
        .overflow_hidden()
        .rounded(theme.radius)
        .border_1()
        .border_color(if open { theme.border } else { theme.muted })
        .child(
            h_flex()
                .id(id.clone())
                .h(px(32.))
                .w_full()
                .gap_2()
                .px_2p5()
                .bg(theme.muted)
                .cursor_pointer()
                .child(chevron.xsmall().text_color(theme.muted_foreground))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_medium()
                        .font_family(theme.mono_font_family.clone())
                        .child(name),
                )
                .when_some(file, |row, file| {
                    row.child(count(file.diff.additions, "+", theme.success))
                        .child(count(file.diff.deletions, "−", theme.danger))
                })
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .justify_end()
                        .whitespace_nowrap()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if open { "Hide change" } else { "Show change" }),
                )
                .on_click(toggle),
        )
        .children(body)
        .into_any_element()
}

/// The lines of `file`, with what to do about those left out.
fn change(
    session: &Entity<Session>,
    key: (usize, usize),
    path: &str,
    file: &FilePreview,
    pending: bool,
    search: Option<(Rc<EditSearch>, usize)>,
    cx: &mut App,
) -> AnyElement {
    let theme = cx.theme().clone();
    let numbers = file.diff.hunks.iter().flat_map(|hunk| &hunk.lines);
    let largest = numbers
        .flat_map(|line| [line.old, line.new])
        .flatten()
        .max();
    let gutter = largest.map(|n| gutter_width(n.to_string().len(), &theme));
    let mut seen = search
        .as_ref()
        .map_or(0, |(search, first)| first + search.matches(path).len());
    let mut rows = Vec::new();
    for (h, hunk) in file.diff.hunks.iter().enumerate() {
        if h > 0 {
            rows.push(
                h_flex()
                    .h(px(DIFF_ROW_HEIGHT))
                    .px_2p5()
                    .bg(theme.muted)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("⋯")
                    .into_any_element(),
            );
        }
        for (line, styled) in hunk.lines.iter().zip(&file.lines[h]) {
            let marks = match &search {
                Some((search, _)) if line.kind != LineKind::NoNewline => {
                    // Tabs draw wider than they are searched, so the line
                    // as drawn is searched too.
                    let marks = search_marks(search, seen, &styled.text, cx);
                    seen += search.matches(&line.text).len();
                    marks
                }
                _ => Vec::new(),
            };
            rows.push(line_row(line, styled, gutter, marks, &theme).into_any_element());
        }
    }
    if file.diff.hunks.is_empty() {
        rows.push(
            div()
                .px_2p5()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("No changes to the contents")
                .into_any_element(),
        );
    }
    let id = format!("edit-{}-{}", key.0, key.1);
    v_flex()
        .w_full()
        .border_t_1()
        .border_color(theme.border)
        .child(
            div()
                .id(SharedString::from(format!("{id}-lines")))
                .w_full()
                .overflow_x_scroll()
                // As wide as the longest line, so every line's tint is.
                .child(v_flex().min_w_full().children(rows)),
        )
        .when(file.hidden > 0, |d| {
            let more = crate::text::count(file.hidden, "more line", "more lines");
            let session = session.clone();
            let path = session.read(cx).edited_file(path);
            d.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .pl_2p5()
                    .pr_1()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(more),
                    )
                    .child(
                        crate::design::compact_button(SharedString::from(format!("{id}-more")))
                            .xsmall()
                            .ghost()
                            .label(if pending { "Show all" } else { "Open diff" })
                            .on_click(move |_, _, cx| {
                                session.update(cx, |s, cx| match pending {
                                    true => s.show_whole_edit(key, cx),
                                    false => {
                                        cx.emit(SessionEvent::OpenChange { path: path.clone() })
                                    }
                                });
                            }),
                    ),
            )
        })
        .into_any_element()
}

/// The tints of the matches in `text`, the first of which is the row's
/// `first`-th.
pub(crate) fn search_marks(
    search: &EditSearch,
    first: usize,
    text: &str,
    cx: &App,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let brand = design::brand(cx);
    search
        .matches(text)
        .into_iter()
        .enumerate()
        .map(|(n, range)| {
            let color = if search.current == Some(first + n) {
                brand.accent.opacity(0.45)
            } else {
                brand.accent_soft
            };
            let style = HighlightStyle {
                background_color: Some(color),
                ..Default::default()
            };
            (range, style)
        })
        .collect()
}
