//! The canvas's Diff tool: a checkout's uncommitted changes, or those of its
//! branch's commits, file by file with syntax highlighting, reloaded while
//! it is shown.

use crate::design::px;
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
    ActiveTheme as _, Sizable as _, StyledExt as _, Theme,
    button::ButtonVariants as _,
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::branch::{self, Load, Loaded, Picked, Target, Trail};
use super::diff::{Changes, DiffLine, FileDiff, FileStatus, LineKind};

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
    /// What the checkout's branch merges into, if it's a ticket's.
    target: Option<Target>,
    trail: Trail,
    /// The changes shown; `None` until the first load picks.
    picked: Option<Picked>,
    /// Where Shift+click extends the pick from.
    anchor: usize,
    trail_scroll: ScrollHandle,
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
    /// A file to show once it is loaded.
    revealing: Option<PathBuf>,
    /// When the viewer was last drawn; polling pauses while it isn't.
    drawn: Option<Instant>,
    _poll: Task<()>,
    _refresh: Option<Task<()>>,
    _prepare: Option<Task<()>>,
}

/// What a file's menu asks of the workspace.
#[derive(Clone, Debug)]
pub enum DiffViewerEvent {
    Open(PathBuf),
    Attach(PathBuf),
}

impl EventEmitter<DiffViewerEvent> for DiffViewer {}

impl DiffViewer {
    /// The changes of the checkout at `dir`, whose branch merges into
    /// `target`.
    pub fn new(dir: PathBuf, target: Option<Target>, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                let Ok(load) = this.read_with(cx, |this, _| {
                    let shown = this.drawn.is_some_and(|at| at.elapsed() < SHOWN);
                    (first || shown).then(|| this.next_load())
                }) else {
                    break;
                };
                if let Some(load) = load {
                    let wanted = load.picked.clone();
                    let loaded = cx
                        .background_executor()
                        .spawn(async move { branch::load(&load) })
                        .await;
                    let shown = this.update(cx, |this, cx| this.apply(loaded, wanted, cx));
                    if shown.is_err() {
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
            target,
            trail: Trail::default(),
            picked: None,
            anchor: 0,
            trail_scroll: ScrollHandle::new(),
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

    fn next_load(&self) -> Load {
        Load {
            dir: self.dir.clone(),
            root: self.known_root(),
            target: self.target.clone(),
            trail: self.changes.is_some().then(|| self.trail.clone()),
            picked: self.picked.clone(),
        }
    }

    /// Loads the changes now.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let load = self.next_load();
        let wanted = load.picked.clone();
        self._refresh = Some(cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { branch::load(&load) })
                .await;
            this.update(cx, |this, cx| this.apply(loaded, wanted, cx))
                .ok();
        }));
    }

    /// Takes a load's result, preparing it to draw when it changed. Dropped
    /// when the pick isn't the one it was `wanted` for any more.
    fn apply(&mut self, loaded: Loaded, wanted: Option<Picked>, cx: &mut Context<Self>) {
        if self.picked != wanted {
            return;
        }
        let Loaded {
            trail,
            picked,
            changes,
        } = loaded;
        let same = self.changes.as_ref() == Some(&changes);
        if !same || self.trail != trail || self.picked.as_ref() != Some(&picked) {
            if self.picked.as_ref() != Some(&picked) {
                self.anchor = 0;
            }
            self.trail = trail;
            self.picked = Some(picked);
            cx.notify();
        }
        if !same {
            self.changes = Some(changes);
            self.prepare(cx);
        }
        self.reveal_loaded(cx);
    }

    /// Shows the changes of `picked` instead.
    fn pick(&mut self, picked: Picked, cx: &mut Context<Self>) {
        if self.picked.as_ref() != Some(&picked) {
            self.picked = Some(picked);
            self.refresh(cx);
        }
        cx.notify();
    }

    /// Picks step `ix` of the trail, or with Shift all up to it.
    pub(crate) fn pick_step(&mut self, ix: usize, extend: bool, cx: &mut Context<Self>) {
        let anchor = extend.then_some(self.anchor);
        if !extend {
            self.anchor = ix;
        }
        if let Some(picked) = self.trail.pick(ix, anchor) {
            self.pick(picked, cx);
        }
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

    /// Unfolds the changes of the file at `path` and scrolls to them: the
    /// uncommitted ones, or else the branch's. Asks for the file itself when
    /// neither has any.
    pub fn reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.revealing = Some(path);
        self.anchor = 0;
        self.picked = Some(Picked::UNCOMMITTED);
        self.refresh(cx);
        cx.notify();
    }

    /// Goes on looking for the file to reveal once a load is in.
    fn reveal_loaded(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(changes)) = (&self.revealing, &self.changes) else {
            return;
        };
        let here = match changes {
            Changes::Files { root, files } => files
                .iter()
                .any(|file| root.join(&file.path) == root.join(path)),
            _ => false,
        };
        if here {
            self.reveal_pending();
        } else if self.picked != Some(Picked::Branch) && self.trail.base.is_some() {
            self.pick(Picked::Branch, cx);
        } else {
            let path = path.clone();
            self.revealing = None;
            cx.emit(DiffViewerEvent::Open(path));
        }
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

    /// Folds every file, or unfolds them when all are.
    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<String> = self
            .prepared
            .iter()
            .flat_map(|p| p.files.iter().map(|f| f.diff.path.clone()))
            .collect();
        if self.all_collapsed() {
            for path in &paths {
                self.collapsed.remove(path);
            }
        } else {
            self.collapsed.extend(paths);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn all_collapsed(&self) -> bool {
        self.prepared.as_ref().is_some_and(|p| {
            !p.files.is_empty()
                && p.files
                    .iter()
                    .all(|f| self.collapsed.contains(&f.diff.path))
        })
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

    /// The steps to pick from: uncommitted work, the branch's commits from
    /// the newest, and what it merges into, for all of it.
    fn steps(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        if self.trail.commits.is_empty() {
            return None;
        }
        let brand = crate::design::brand(cx);
        let picked = self.picked.as_ref().and_then(|p| self.trail.range(p));
        let chip = |id: ElementId, on: bool| {
            h_flex()
                .id(id)
                .flex_shrink_0()
                .h(px(26.))
                .px(px(9.))
                .rounded(px(6.))
                .text_xs()
                .font_semibold()
                .whitespace_nowrap()
                .cursor_pointer()
                .map(|d| match on {
                    true => d.bg(brand.accent_soft).text_color(brand.accent_text),
                    false => d
                        .bg(theme.muted)
                        .text_color(theme.muted_foreground)
                        .hover(|s| s.bg(theme.secondary_hover)),
                })
        };
        let link = || div().flex_shrink_0().w(px(10.)).h(px(1.)).bg(theme.border);
        let on = |ix: usize| picked.as_ref().is_some_and(|range| range.contains(&ix));
        let mut steps: Vec<AnyElement> = vec![
            chip("diff-uncommitted".into(), on(0))
                .child("Uncommitted")
                .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                    this.pick_step(0, event.modifiers().shift, cx)
                }))
                .into_any_element(),
        ];
        for (n, commit) in self.trail.commits.iter().enumerate() {
            let ix = n + 1;
            let hash = commit.hash.get(..8).unwrap_or(&commit.hash);
            let tooltip = SharedString::from(format!(
                "{} · {hash}\nShift+click picks all up to it",
                commit.subject
            ));
            steps.push(link().into_any_element());
            steps.push(
                chip(("diff-commit", n).into(), on(ix))
                    .child(
                        div()
                            .max_w(px(220.))
                            .truncate()
                            .child(commit.subject.clone()),
                    )
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        this.pick_step(ix, event.modifiers().shift, cx)
                    }))
                    .into_any_element(),
            );
        }
        if let Some((name, _)) = &self.trail.base {
            let tooltip = SharedString::from(format!("Everything since {name}"));
            steps.push(link().into_any_element());
            steps.push(
                h_flex()
                    .id("diff-branch")
                    .flex_shrink_0()
                    .h(px(26.))
                    .px_1p5()
                    .rounded(px(6.))
                    .text_xs()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.muted))
                    .when(self.picked == Some(Picked::Branch), |d| {
                        d.text_color(brand.accent_text).font_semibold()
                    })
                    .child(name.clone())
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.anchor = 0;
                        this.pick(Picked::Branch, cx)
                    }))
                    .into_any_element(),
            );
        }
        Some(
            h_flex()
                .id("diff-steps")
                .flex_shrink_0()
                .h(px(42.))
                .w_full()
                .gap_1p5()
                .px_3()
                .overflow_x_scroll()
                .track_scroll(&self.trail_scroll)
                .border_b_1()
                .border_color(theme.border)
                .children(steps)
                .into_any_element(),
        )
    }

    /// What is picked, in words.
    fn picked_text(&self) -> String {
        let name = self.trail.base.as_ref().map(|(name, _)| name.as_str());
        match (&self.picked, name) {
            (Some(Picked::Branch), Some(name)) => format!("Branch vs {name}"),
            (Some(picked @ Picked::Steps { .. }), _) => {
                let Some(range) = self.trail.range(picked) else {
                    return String::new();
                };
                // Step 0 is the uncommitted work.
                let commits = range.clone().filter(|ix| *ix > 0).count();
                match (range.contains(&0), *range.end()) {
                    (true, 0) => "Uncommitted".into(),
                    (with, _) => {
                        let commits = crate::text::count(commits, "commit", "commits");
                        match with {
                            true => format!("{commits} and uncommitted"),
                            false => format!("{commits} selected"),
                        }
                    }
                }
            }
            _ => String::new(),
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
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
        let root = SharedString::from(root.to_string_lossy().into_owned());
        let collapsed = self.all_collapsed();
        let fold = if collapsed {
            "Expand all"
        } else {
            "Collapse all"
        };
        h_flex()
            .flex_shrink_0()
            .h(px(34.))
            .gap_1p5()
            .pl_3()
            .pr_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .id("diff-picked")
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.picked_text())
                    .tooltip(move |window, cx| Tooltip::new(root.clone()).build(window, cx)),
            )
            .children(summary)
            .child(div().flex_1())
            .child(
                crate::design::button("diff-collapse")
                    .icon(if collapsed {
                        Lucide::ChevronsUpDown
                    } else {
                        Lucide::ChevronsDownUp
                    })
                    .xsmall()
                    .ghost()
                    .accessibility_label(fold)
                    .tooltip(fold)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx))),
            )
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
                    let actions = file_actions(
                        f,
                        prepared.root.join(&file.path),
                        file.status != FileStatus::Deleted,
                        cx,
                    );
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
                        .child(actions)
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
                note(match self.picked {
                    Some(Picked::UNCOMMITTED) | None => "No uncommitted changes".into(),
                    _ => "No changes".into(),
                })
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
            .children(self.steps(cx))
            .child(self.toolbar(cx))
            .child(body)
    }
}

/// A file's `⋯` menu. The file at `path` is gone unless it `exists`.
fn file_actions(
    f: usize,
    path: PathBuf,
    exists: bool,
    cx: &mut Context<DiffViewer>,
) -> impl IntoElement + use<> {
    let viewer = cx.entity();
    crate::design::compact_button(("diff-actions", f))
        .icon(Lucide::Ellipsis)
        .ghost()
        .accessibility_label("File actions")
        .tooltip("File actions")
        .on_click(|_, _, cx| cx.stop_propagation())
        .dropdown_menu(move |menu, _, _| {
            let emit = |label: &str, event: DiffViewerEvent| {
                let viewer = viewer.clone();
                PopupMenuItem::new(label.to_string()).on_click(move |_, _, cx| {
                    let event = event.clone();
                    viewer.update(cx, |_, cx| cx.emit(event));
                })
            };
            let (open, copy) = (path.clone(), path.clone());
            let menu = if exists {
                menu.item(emit(
                    "Open in editor tab",
                    DiffViewerEvent::Open(path.clone()),
                ))
                .item(
                    PopupMenuItem::new("Open in default app")
                        .on_click(move |_, _, _| crate::launch::open_url(&open)),
                )
                .item(emit(
                    "Attach to message",
                    DiffViewerEvent::Attach(path.clone()),
                ))
            } else {
                menu
            };
            menu.item(PopupMenuItem::new("Copy path").on_click(move |_, _, cx| {
                let text = copy.to_string_lossy().into_owned();
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }))
        })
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
    px(digits as f32 * crate::design::units(theme.mono_font_size) * 0.62 + 12.)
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
