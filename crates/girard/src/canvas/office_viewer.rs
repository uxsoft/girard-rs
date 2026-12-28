//! The canvas's Office tool: a Word document as text, a workbook as a grid
//! or a presentation as its slides' text and notes, read again whenever the
//! file changes on disk.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _,
    button::ButtonVariants as _,
    h_flex,
    table::{Column, DataTable, TableDelegate, TableState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::file_editor::{Stamp, file_stamp};
use crate::design::px;
use crate::office::{self, Document, Problem, Sheet, Slide};

/// How often an open document is checked for changes.
const POLL: Duration = Duration::from_secs(1);
/// How often a version that can't be read is tried again before the viewer
/// says so: it may be half-written.
const TRIES: u32 = 3;
/// A column's width unless the sheet sets one, and the widest it opens, in
/// characters.
const COLUMN_CHARS: f64 = 12.;
const MAX_COLUMN_CHARS: f64 = 60.;

pub struct OfficeViewer {
    path: PathBuf,
    /// The last version that could be read.
    document: Option<Arc<Document>>,
    /// Why the file on disk can't be shown.
    problem: Option<Problem>,
    stamp: Stamp,
    /// How many times in a row the file as it is couldn't be read.
    failures: u32,
    /// The sheet on show, and its grid.
    sheet: usize,
    grid: Entity<TableState<Grid>>,
    /// The slide on show.
    slide: usize,
    slides_focus: FocusHandle,
    slides_scroll: UniformListScrollHandle,
    _poll: Task<()>,
}

impl OfficeViewer {
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let grid = cx.new(|cx| {
            TableState::new(Grid::default(), window, cx)
                .cell_selectable(true)
                .row_header(false)
                .row_selectable(false)
                .col_selectable(false)
                .col_movable(false)
                .sortable(false)
        });
        let poll = cx.spawn(async move |this, cx| {
            super::poll::follow(&this, cx, POLL, async |cx, first| {
                let (path, stamp, retry, shown) = this.read_with(cx, |this, _| {
                    let retry = (1..TRIES).contains(&this.failures);
                    (this.path.clone(), this.stamp, retry, this.document.clone())
                })?;
                let loaded = cx
                    .background_executor()
                    .spawn(async move {
                        // Before reading: a write during it is seen next time.
                        let now = file_stamp(&path);
                        (now != stamp || first || retry).then(|| {
                            // Compared and, if it is the same, dropped here:
                            // a workbook may have millions of cells.
                            let changed = office::load(&path).map(|document| {
                                (shown.as_deref() != Some(&document)).then(|| Arc::new(document))
                            });
                            (now, changed)
                        })
                    })
                    .await;
                if let Some((stamp, loaded)) = loaded {
                    this.update(cx, |this, cx| this.loaded(stamp, loaded, cx))?;
                }
                Ok(())
            })
            .await
        });
        Self {
            path,
            document: None,
            problem: None,
            stamp: None,
            failures: 0,
            sheet: 0,
            grid,
            slide: 0,
            slides_focus: cx.focus_handle(),
            slides_scroll: UniformListScrollHandle::new(),
            _poll: poll,
        }
    }

    /// A read of the file at `stamp`: the document, unless it is the one on
    /// show.
    fn loaded(
        &mut self,
        stamp: Stamp,
        loaded: Result<Option<Arc<Document>>, Problem>,
        cx: &mut Context<Self>,
    ) {
        match loaded {
            Ok(changed) => {
                self.failures = 0;
                self.problem = None;
                if let Some(document) = changed {
                    self.show(document, cx);
                }
            }
            Err(problem) => {
                self.failures = if stamp == self.stamp {
                    self.failures + 1
                } else {
                    1
                };
                self.problem = Some(problem);
            }
        }
        self.stamp = stamp;
        cx.notify();
    }

    /// Shows `document` where the last version was: on the sheet of the same
    /// name, or the same slide, as far as there still is one.
    fn show(&mut self, document: Arc<Document>, cx: &mut Context<Self>) {
        let mut old_sheet = None;
        match &*document {
            Document::Excel { sheets } => {
                let name = match self.document.as_deref() {
                    Some(Document::Excel { sheets }) => sheets.get(self.sheet).map(|s| &s.name),
                    _ => None,
                };
                let same = sheets.iter().position(|s| Some(&s.name) == name);
                self.sheet = same.unwrap_or(self.sheet.min(sheets.len().saturating_sub(1)));
                let sheet = sheets.get(self.sheet).cloned().unwrap_or_default();
                self.grid.update(cx, |grid, cx| {
                    let selected = grid.selected_cell();
                    let (rows, cols) = (sheet.rows as usize, sheet.cols as usize);
                    old_sheet = Some(std::mem::replace(&mut grid.delegate_mut().sheet, sheet));
                    grid.refresh(cx);
                    if let Some((row, col)) = selected
                        && (row >= rows || col > cols)
                    {
                        grid.clear_selection(cx);
                    }
                    cx.notify();
                });
            }
            Document::PowerPoint { slides } => {
                self.slide = self.slide.min(slides.len().saturating_sub(1));
            }
            Document::Word { .. } => {}
        }
        // Freeing millions of cells takes a while too.
        let old = (self.document.replace(document), old_sheet);
        cx.background_executor()
            .spawn(async move { drop(old) })
            .detach();
    }

    /// Whether the file has long been unreadable or gone, rather than being
    /// written, and what is on show is an old version.
    fn is_stale(&self) -> bool {
        self.document.is_some() && self.failures >= TRIES
    }

    fn select_sheet(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(Document::Excel { sheets }) = self.document.as_deref() else {
            return;
        };
        let Some(sheet) = sheets.get(ix).cloned() else {
            return;
        };
        self.sheet = ix;
        self.grid.update(cx, |grid, cx| {
            grid.delegate_mut().sheet = sheet;
            grid.clear_selection(cx);
            grid.refresh(cx);
            grid.scroll_to_row(0, cx);
            grid.scroll_to_col(0, cx);
        });
        cx.notify();
    }

    fn select_slide(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(Document::PowerPoint { slides }) = self.document.as_deref() else {
            return;
        };
        self.slide = ix.min(slides.len().saturating_sub(1));
        self.slides_scroll
            .scroll_to_item(self.slide, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn slides_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let to = match event.keystroke.key.as_str() {
            "up" => self.slide.saturating_sub(1),
            "down" => self.slide + 1,
            "home" => 0,
            "end" => usize::MAX,
            _ => return,
        };
        self.select_slide(to, cx);
        cx.stop_propagation();
    }

    /// Copies the selected cell.
    fn grid_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.key != "c" || !keystroke.modifiers.secondary(cx) {
            return;
        }
        let grid = self.grid.read(cx);
        let Some((row, col)) = grid.selected_cell() else {
            return;
        };
        let text = grid.delegate().text(row, col).to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.stop_propagation();
    }

    fn toolbar(&self, cx: &App) -> impl IntoElement {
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
            .child(
                crate::design::button("office-open-external")
                    .icon(Lucide::ExternalLink)
                    .xsmall()
                    .ghost()
                    .accessibility_label("Open in default app")
                    .tooltip("Open in default app")
                    .on_click(move |_, _, _| crate::launch::open_url(&path)),
            )
    }

    fn word(&self, markdown: SharedString) -> AnyElement {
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
                self.text("word", markdown)
                    .scrollable(true)
                    .size_full()
                    .px_4()
                    .py_3(),
            )
            .into_any_element()
    }

    fn text(&self, part: &str, markdown: SharedString) -> gpui_kit::base::TextView {
        let id = format!("canvas-office-{part}-{}", self.path.to_string_lossy());
        let folder = self.path.parent().unwrap_or(Path::new("/"));
        crate::markdown::markdown(SharedString::from(id), markdown, folder)
    }

    fn excel(&self, sheets: &[Arc<Sheet>], cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let body = match sheets.get(self.sheet) {
            None => super::note("This workbook has no visible sheets.".into(), theme),
            Some(sheet) if sheet.problem.is_some() => {
                super::note(sheet.problem.clone().unwrap_or_default(), theme)
            }
            Some(sheet) if sheet.cells.is_empty() => {
                super::note("This sheet is empty.".into(), theme)
            }
            Some(sheet) => div()
                .flex_1()
                .min_h_0()
                .capture_key_down(cx.listener(Self::grid_key))
                .child(
                    DataTable::new(&self.grid)
                        .xsmall()
                        .bordered(false)
                        .accessibility_label(sheet.name.clone()),
                )
                .into_any_element(),
        };
        let tabs = sheets.iter().enumerate().map(|(ix, sheet)| {
            let button = crate::design::button(("office-sheet", ix))
                .label(sheet.name.clone())
                .xsmall()
                .on_click(cx.listener(move |this, _, _, cx| this.select_sheet(ix, cx)));
            if ix == self.sheet {
                button.secondary()
            } else {
                button.ghost()
            }
        });
        v_flex()
            .flex_1()
            .min_h_0()
            .child(body)
            .child(
                h_flex()
                    .id("office-sheets")
                    .flex_shrink_0()
                    .overflow_x_scroll()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .children(tabs),
            )
            .into_any_element()
    }

    fn powerpoint(&self, slides: &[Slide], cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let Some(slide) = slides.get(self.slide) else {
            return super::note("This presentation has no slides.".into(), theme);
        };
        let list = uniform_list(
            "office-slides",
            slides.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.filter_map(|ix| this.slide_row(ix, cx)).collect()
            }),
        )
        .track_scroll(&self.slides_scroll)
        .size_full()
        .p_1();
        let plain = |text: &str| SharedString::from(crate::markdown::plain_text_markdown(text));
        let muted = theme.muted_foreground;
        let part = |name: &str| format!("{name}-{}", self.slide);
        h_flex()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .child(
                div()
                    .w(px(168.))
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(theme.border)
                    .track_focus(&self.slides_focus)
                    .on_key_down(cx.listener(Self::slides_key))
                    .child(list),
            )
            .child(
                v_flex()
                    .id(("office-slide", self.slide))
                    .flex_1()
                    .min_w_0()
                    .overflow_y_scroll()
                    .gap_4()
                    .px_4()
                    .py_3()
                    .text_sm()
                    .map(|this| {
                        if slide.text.is_empty() {
                            this.child(div().text_color(muted).child("This slide has no text."))
                        } else {
                            this.child(self.text(&part("slide"), plain(&slide.text)))
                        }
                    })
                    .when(!slide.notes.is_empty(), |this| {
                        this.child(
                            v_flex()
                                .gap_1()
                                .pt_3()
                                .border_t_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(muted)
                                        .child("Notes"),
                                )
                                .child(self.text(&part("notes"), plain(&slide.notes))),
                        )
                    }),
            )
            .into_any_element()
    }

    fn slide_row(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Document::PowerPoint { slides }) = self.document.as_deref() else {
            return None;
        };
        let slide = slides.get(ix)?;
        let theme = cx.theme();
        let selected = ix == self.slide;
        Some(
            h_flex()
                .id(("office-slide-row", ix))
                .w_full()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(theme.radius)
                .text_sm()
                .when(selected, |this| this.bg(theme.accent))
                .when(!selected, |this| {
                    this.hover(|this| this.bg(theme.accent.opacity(0.5)))
                })
                // Slides a show skips.
                .when(slide.hidden, |this| this.opacity(0.5))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child((ix + 1).to_string()),
                )
                .child(div().min_w_0().truncate().child(slide.title.clone()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.slides_focus, cx);
                    this.select_slide(ix, cx);
                }))
                .into_any_element(),
        )
    }
}

impl Render for OfficeViewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        let theme = cx.theme();
        let stale = self.is_stale();
        let body = match (self.document.as_deref(), &self.problem) {
            // Not at once: some programs save by deleting the file first.
            (Some(_), Some(Problem::Missing)) if stale => {
                super::note(Problem::Missing.to_string(), theme)
            }
            (Some(Document::Word { markdown, .. }), _) if markdown.trim().is_empty() => {
                super::note("This document is empty.".into(), theme)
            }
            (Some(Document::Word { markdown, .. }), _) => self.word(markdown.clone()),
            (Some(Document::Excel { sheets }), _) => self.excel(sheets, cx),
            (Some(Document::PowerPoint { slides }), _) => self.powerpoint(slides, cx),
            (None, Some(problem)) => super::note(problem.to_string(), theme),
            (None, None) => super::note(String::new(), theme),
        };
        let theme = cx.theme();
        let notice = match &self.problem {
            Some(Problem::Unreadable(why)) if stale => Some(
                div()
                    .flex_shrink_0()
                    .px_4()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.warning)
                    .child(format!("Couldn't read the latest version. {why}")),
            ),
            _ => None,
        };
        // Sized to the canvas: the scrolling views below take their height
        // from here and would otherwise collapse to nothing.
        v_flex()
            .size_full()
            .flex_1()
            .min_h_0()
            .child(self.toolbar(cx))
            .children(notice)
            .child(body)
    }
}

/// A sheet as the table draws it: its rows' numbers, then its columns.
#[derive(Default)]
struct Grid {
    sheet: Arc<Sheet>,
}

impl Grid {
    fn cell(&self, row: usize, col: usize) -> Option<&office::Cell> {
        self.sheet.cells.get(&(row as u32 + 1, col as u32))
    }

    fn text(&self, row: usize, col: usize) -> SharedString {
        match col {
            0 => (row + 1).to_string().into(),
            _ => self
                .cell(row, col)
                .map(|c| c.text.clone())
                .unwrap_or_default(),
        }
    }
}

impl TableDelegate for Grid {
    fn columns_count(&self, _: &App) -> usize {
        self.sheet.cols as usize + 1
    }

    fn rows_count(&self, _: &App) -> usize {
        self.sheet.rows as usize
    }

    fn column(&self, col: usize, _: &App) -> Column {
        if col == 0 {
            let digits = self.sheet.rows.max(100).to_string().len();
            return Column::new("row", "")
                .width(px(16. + 8. * digits as f32))
                .fixed_left()
                .resizable(false)
                .selectable(false)
                .text_right();
        }
        let name = office::column_name(col as u32);
        let chars = self.sheet.widths.get(&(col as u32)).copied();
        let chars = chars.unwrap_or(COLUMN_CHARS).clamp(2., MAX_COLUMN_CHARS);
        Column::new(name.clone(), name).width(px(16. + 7. * chars as f32))
    }

    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let number = self.cell(row, col).is_some_and(|c| c.number);
        div()
            .w_full()
            .truncate()
            .when(number, |this| this.text_right())
            .when(col == 0, |this| {
                this.text_color(cx.theme().muted_foreground)
            })
            .child(self.text(row, col))
    }

    fn cell_label(&self, row: usize, col: usize, _: &App) -> Option<SharedString> {
        Some(self.text(row, col)).filter(|text| !text.is_empty())
    }

    fn cell_text(&self, row: usize, col: usize, _: &App) -> String {
        self.text(row, col).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::office::fixtures;
    use crate::workspace::test_support::plain_cx;

    struct Rig {
        dir: tempfile::TempDir,
        cx: HeadlessAppContext,
        window: AnyWindowHandle,
        viewer: Entity<OfficeViewer>,
    }

    impl Rig {
        fn open(name: &str, bytes: &[u8]) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            let mut cx = plain_cx();
            let mut viewer = None;
            let window = cx
                .open_window(
                    size(gpui_kit::px(600.), gpui_kit::px(400.)),
                    |window, cx| {
                        let view = cx.new(|cx| OfficeViewer::new(path, window, cx));
                        viewer = Some(view.clone());
                        cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
                    },
                )
                .unwrap();
            let mut rig = Self {
                dir,
                cx,
                window: window.into(),
                viewer: viewer.unwrap(),
            };
            rig.tick();
            rig
        }

        /// Lets the next check run, and draws what it found.
        fn tick(&mut self) {
            self.cx.advance_clock(POLL);
            self.cx.run_until_parked();
            self.cx
                .update_window(self.window, |_, window, cx| window.draw(cx).clear(cx))
                .unwrap();
        }

        fn path(&mut self) -> PathBuf {
            self.cx.update(|cx| self.viewer.read(cx).path.clone())
        }

        fn write(&mut self, bytes: &[u8]) {
            std::fs::write(self.path(), bytes).unwrap();
            self.tick();
        }

        /// Replaces the file by renaming another over it, as Office does.
        fn replace(&mut self, bytes: &[u8]) {
            let other = self.dir.path().join("~new");
            std::fs::write(&other, bytes).unwrap();
            std::fs::rename(other, self.path()).unwrap();
            self.tick();
        }

        fn text(&mut self) -> String {
            self.read(|v| v.document.as_ref().unwrap().text(0, 10_000).text)
        }

        fn read<R>(&mut self, f: impl FnOnce(&OfficeViewer) -> R) -> R {
            self.cx.update(|cx| f(self.viewer.read(cx)))
        }
    }

    #[::core::prelude::v1::test]
    fn follows_every_format() {
        for (name, versions) in [
            (
                "a.docx",
                ["One", "Second", "Third one"].map(|t| fixtures::docx(&[t])),
            ),
            (
                "a.xlsx",
                ["One", "Second", "Third one"].map(|t| fixtures::xlsx(&[("B2", t)])),
            ),
            (
                "a.pptx",
                ["One", "Second", "Third one"].map(|t| fixtures::pptx(t, "n")),
            ),
        ] {
            let mut rig = Rig::open(name, &versions[0]);
            assert!(rig.text().contains("One"), "{name}");
            rig.write(&versions[1]);
            assert!(rig.text().contains("Second"), "{name}");
            rig.replace(&versions[2]);
            assert!(rig.text().contains("Third one"), "{name}");
        }
    }

    #[::core::prelude::v1::test]
    fn keeps_the_last_version_while_a_new_one_is_written() {
        let mut rig = Rig::open("a.docx", &fixtures::docx(&["Old"]));
        let new = fixtures::docx(&["New"]);
        rig.write(&new[..new.len() / 2]);
        assert!(rig.text().contains("Old"));
        assert_eq!(rig.read(|v| v.failures), 1);
        rig.tick();
        rig.tick();
        assert_eq!(rig.read(|v| v.failures), TRIES);
        // Given up on until it changes.
        rig.tick();
        assert_eq!(rig.read(|v| v.failures), TRIES);
        rig.write(&new);
        assert!(rig.text().contains("New"));
        assert_eq!(rig.read(|v| (v.failures, v.problem.clone())), (0, None));

        std::fs::remove_file(rig.path()).unwrap();
        rig.tick();
        // Not said at once: it may be about to be written again.
        assert_eq!(rig.read(|v| v.problem.clone()), Some(Problem::Missing));
        assert!(!rig.read(|v| v.is_stale()));
        rig.tick();
        rig.tick();
        assert!(rig.read(|v| v.is_stale()));
        rig.write(&fixtures::docx(&["Back"]));
        assert!(rig.text().contains("Back"));
        assert_eq!(rig.read(|v| v.problem.clone()), None);
    }

    #[::core::prelude::v1::test]
    fn stays_where_it_was_on_reload() {
        let mut rig = Rig::open("a.xlsx", &fixtures::xlsx(&[("C9", "x")]));
        let grid = rig.read(|v| v.grid.clone());
        rig.cx
            .update(|cx| grid.update(cx, |g, cx| g.set_selected_cell(4, 2, cx)));
        rig.write(&fixtures::xlsx(&[("C9", "changed")]));
        let selected = |rig: &mut Rig| rig.cx.update(|cx| grid.read(cx).selected_cell());
        assert_eq!(selected(&mut rig), Some((4, 2)));
        rig.write(&fixtures::xlsx(&[("A1", "small")]));
        assert_eq!(selected(&mut rig), None);

        let sheet = |name: &str| {
            let cell = office::Cell {
                text: "1".into(),
                number: true,
            };
            Arc::new(Sheet {
                name: name.to_string().into(),
                rows: 1,
                cols: 1,
                cells: [((1, 1), cell)].into(),
                ..Default::default()
            })
        };
        let slide = |title: &str| Slide {
            title: title.to_string().into(),
            hidden: false,
            text: "".into(),
            notes: "".into(),
        };
        let viewer = rig.viewer.clone();
        rig.cx.update(|cx| {
            viewer.update(cx, |v, cx| {
                v.show(
                    Arc::new(Document::Excel {
                        sheets: vec![sheet("A"), sheet("B")],
                    }),
                    cx,
                );
                v.select_sheet(1, cx);
                let sheets = vec![sheet("A"), sheet("New"), sheet("B")];
                v.show(Arc::new(Document::Excel { sheets }), cx);
                assert_eq!(v.sheet, 2);
                assert_eq!(v.grid.read(cx).delegate().sheet.name.as_ref(), "B");
                v.show(
                    Arc::new(Document::Excel {
                        sheets: vec![sheet("A")],
                    }),
                    cx,
                );
                assert_eq!(v.sheet, 0);

                v.show(
                    Arc::new(Document::PowerPoint {
                        slides: vec![slide("1"), slide("2")],
                    }),
                    cx,
                );
                v.select_slide(usize::MAX, cx);
                assert_eq!(v.slide, 1);
                v.show(
                    Arc::new(Document::PowerPoint {
                        slides: vec![slide("1"), slide("2!")],
                    }),
                    cx,
                );
                assert_eq!(v.slide, 1);
                v.show(
                    Arc::new(Document::PowerPoint {
                        slides: vec![slide("1")],
                    }),
                    cx,
                );
                assert_eq!(v.slide, 0);
            })
        });
    }
}
