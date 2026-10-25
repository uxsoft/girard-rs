//! The canvas's Files tool: the folder a canvas belongs to as a tree, with
//! git status and ignored files, reloaded while it is shown. Double-clicking
//! a file opens it in a canvas tab; the context menu creates, renames and
//! trashes files. Names are typed in place, in the row (F2 renames).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    button::{ButtonVariant, ButtonVariants as _},
    h_flex,
    menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::diff::FileStatus;
use super::files::{self, Entry, GitState, Listing};
use crate::inline_name::{self, InlineName, InlineNameEvent};
use crate::movable_dialog::MovableDialogExt as _;

/// How often a shown tree is reloaded.
const POLL: Duration = Duration::from_secs(2);
/// How recently the explorer must have been drawn to count as shown.
const SHOWN: Duration = Duration::from_secs(3);
const ROW_HEIGHT: f32 = 24.;
const INDENT: f32 = 12.;

/// What the explorer asks of the workspace.
#[derive(Clone, Debug, PartialEq)]
pub enum FileExplorerEvent {
    /// Show the file in a canvas tab.
    Open(PathBuf),
    /// Attach the file to the message being written.
    Attach(PathBuf),
    /// A file or folder was renamed; tabs showing it should follow.
    Renamed { from: PathBuf, to: PathBuf },
}

/// An entry as drawn, `depth` levels below the root.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    entry: Entry,
    depth: usize,
    /// The row a new file or folder is named in, before it exists.
    new: bool,
}

/// What a name typed in place is for.
#[derive(Clone)]
enum Edit {
    Rename(Entry),
    New { dir: PathBuf, folder: bool },
}

struct Editing {
    edit: Edit,
    name: Entity<InlineName>,
    _subscription: Subscription,
}

/// A load's result: the listings of the folders on screen, and git's view.
struct Snapshot {
    listings: HashMap<PathBuf, Listing>,
    git: Option<GitState>,
}

pub struct FileExplorer {
    root: PathBuf,
    /// Open folders, kept while a parent is closed.
    expanded: HashSet<PathBuf>,
    /// The entries of the root and of the open folders on screen.
    listings: HashMap<PathBuf, Listing>,
    git: Option<GitState>,
    /// Whether the first load has finished.
    loaded: bool,
    selected: Option<PathBuf>,
    /// The name being typed in a row.
    editing: Option<Editing>,
    rows: Arc<Vec<Row>>,
    scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
    /// When the explorer was last drawn; polling pauses while it isn't.
    drawn: Option<Instant>,
    _poll: Task<()>,
    _refresh: Option<Task<()>>,
}

impl EventEmitter<FileExplorerEvent> for FileExplorer {}

impl Focusable for FileExplorer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FileExplorer {
    pub fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let poll = cx.spawn(async move |this, cx| {
            let mut first = true;
            loop {
                let Ok((root, dirs, shown)) = this.read_with(cx, |this, _| {
                    let shown = this.drawn.is_some_and(|at| at.elapsed() < SHOWN);
                    (this.root.clone(), this.visible_dirs(), shown)
                }) else {
                    break;
                };
                if first || shown {
                    let snapshot = cx
                        .background_executor()
                        .spawn(async move { load(&root, dirs) })
                        .await;
                    if this
                        .update(cx, |this, cx| this.apply(snapshot, cx))
                        .is_err()
                    {
                        break;
                    }
                    first = false;
                }
                cx.background_executor().timer(POLL).await;
            }
        });
        Self {
            root,
            expanded: HashSet::new(),
            listings: HashMap::new(),
            git: None,
            loaded: false,
            selected: None,
            editing: None,
            rows: Arc::new(Vec::new()),
            scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
            drawn: None,
            _poll: poll,
            _refresh: None,
        }
    }

    /// The rows shown, as paths relative to the root with a `/` after
    /// folders, and their status letters.
    #[cfg(test)]
    pub fn row_summary(&self) -> Vec<(String, Option<&'static str>, bool)> {
        self.rows
            .iter()
            .map(|row| {
                let relative = row
                    .entry
                    .path
                    .strip_prefix(&self.root)
                    .unwrap_or(&row.entry.path);
                let mut name = relative.to_string_lossy().replace('\\', "/");
                if row.entry.is_dir {
                    name.push('/');
                }
                let git = self.git.as_ref();
                (
                    name,
                    git.and_then(|g| g.status_of(&row.entry.path))
                        .map(FileStatus::letter),
                    git.is_some_and(|g| g.is_ignored(&row.entry.path)),
                )
            })
            .collect()
    }

    /// Opens `path`'s folder and names it in place, as F2 on it does.
    #[cfg(test)]
    pub fn preview_rename(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dir) = path.parent() {
            self.listings
                .insert(dir.to_path_buf(), files::list_dir(dir));
            self.expanded.insert(dir.to_path_buf());
        }
        self.listings
            .insert(self.root.clone(), files::list_dir(&self.root));
        self.loaded = true;
        self.rebuild_rows();
        self.selected = Some(path.to_path_buf());
        let entry = Entry {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            path: path.to_path_buf(),
            is_dir: false,
        };
        self.rename(&entry, window, cx);
    }

    /// Opens or closes folder `path`, as a click on it does.
    #[cfg(test)]
    pub fn toggle_folder(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.toggle(path, cx);
    }

    /// The root and the open folders whose parents are open too.
    fn visible_dirs(&self) -> Vec<PathBuf> {
        let shown = |dir: &&PathBuf| {
            dir.starts_with(&self.root)
                && dir
                    .ancestors()
                    .skip(1)
                    .take_while(|parent| *parent != self.root)
                    .all(|parent| self.expanded.contains(parent))
        };
        std::iter::once(self.root.clone())
            .chain(self.expanded.iter().filter(shown).cloned())
            .collect()
    }

    /// Loads the folders on screen and the git status now.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let (root, dirs) = (self.root.clone(), self.visible_dirs());
        self._refresh = Some(cx.spawn(async move |this, cx| {
            let snapshot = cx
                .background_executor()
                .spawn(async move { load(&root, dirs) })
                .await;
            this.update(cx, |this, cx| this.apply(snapshot, cx)).ok();
        }));
    }

    /// Takes a load's result. Folders opened while it ran keep their own
    /// listing, and open folders that are gone are forgotten.
    fn apply(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        let Snapshot { mut listings, git } = snapshot;
        for (dir, listing) in &self.listings {
            if self.expanded.contains(dir) && !listings.contains_key(dir) {
                listings.insert(dir.clone(), listing.clone());
            }
        }
        if self.loaded && listings == self.listings && git == self.git {
            return;
        }
        self.loaded = true;
        self.expanded
            .retain(|dir| listings.get(dir).is_none_or(Result::is_ok));
        self.listings = listings;
        self.git = git;
        self.rebuild_rows();
        cx.notify();
    }

    /// Flattens the listings again. The selection is kept even while its
    /// row is missing: a new file is selected before a load lists it.
    fn rebuild_rows(&mut self) {
        let mut rows = rows(&self.root, &self.listings, &self.expanded);
        // A new entry is named at the top of its folder.
        if let Some(Editing {
            edit: Edit::New { dir, folder },
            ..
        }) = &self.editing
        {
            let (at, depth) = match rows.iter().position(|row| &row.entry.path == dir) {
                Some(ix) => (ix + 1, rows[ix].depth + 1),
                None => (0, 0),
            };
            rows.insert(
                at,
                Row {
                    entry: Entry {
                        name: String::new(),
                        // No file can have this name, so nothing matches it.
                        path: dir.join("\0new"),
                        is_dir: *folder,
                    },
                    depth,
                    new: true,
                },
            );
        }
        self.rows = Arc::new(rows);
    }

    fn toggle(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.expanded.remove(path) {
            self.rebuild_rows();
            cx.notify();
        } else {
            self.expand(path.to_path_buf(), cx);
        }
    }

    /// Opens folder `dir`, listing it in the background.
    fn expand(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if !self.expanded.insert(dir.clone()) {
            return;
        }
        self.rebuild_rows();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let listing = cx
                .background_executor()
                .spawn({
                    let dir = dir.clone();
                    async move { files::list_dir(&dir) }
                })
                .await;
            this.update(cx, |this, cx| {
                this.listings.insert(dir, listing);
                this.rebuild_rows();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanded.clear();
        self.rebuild_rows();
        cx.notify();
    }

    fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.rows.iter().position(|row| &row.entry.path == selected)
    }

    fn selected_entry(&self) -> Option<Entry> {
        self.selected_index().map(|ix| self.rows[ix].entry.clone())
    }

    fn select_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(ix) {
            self.selected = Some(row.entry.path.clone());
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    /// Where New file and New folder create: the selected folder, a
    /// selected file's folder, else the root.
    fn target_dir(&self) -> PathBuf {
        match self.selected_entry() {
            Some(entry) if entry.is_dir => entry.path,
            Some(entry) => entry
                .path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.root.clone()),
            None => self.root.clone(),
        }
    }

    fn open(&mut self, entry: &Entry, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.toggle(&entry.path, cx);
        } else {
            cx.emit(FileExplorerEvent::Open(entry.path.clone()));
        }
    }

    /// Names a new file, or folder, in `dir` in a row at its top.
    fn new_entry(
        &mut self,
        dir: PathBuf,
        folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if dir != self.root {
            self.expand(dir.clone(), cx);
        }
        self.edit(Edit::New { dir, folder }, "", 0..0, window, cx);
    }

    /// Turns `entry`'s name into an input, its stem selected.
    fn rename(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let selection = inline_name::stem(&entry.name, entry.is_dir);
        self.edit(
            Edit::Rename(entry.clone()),
            &entry.name.clone(),
            selection,
            window,
            cx,
        );
    }

    fn edit(
        &mut self,
        edit: Edit,
        value: &str,
        selection: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = cx.new(|cx| {
            InlineName::new(
                value,
                selection,
                |name| files::validate_name(name).is_ok(),
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(&name, window, Self::name_event);
        self.editing = Some(Editing {
            edit,
            name,
            _subscription: subscription,
        });
        self.rebuild_rows();
        if let Some(ix) = self.editing_index() {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// The row whose name is being typed.
    fn editing_index(&self) -> Option<usize> {
        let editing = self.editing.as_ref()?;
        self.rows.iter().position(|row| match &editing.edit {
            Edit::Rename(entry) => !row.new && row.entry.path == entry.path,
            Edit::New { .. } => row.new,
        })
    }

    fn name_event(
        &mut self,
        name: &Entity<InlineName>,
        event: &InlineNameEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.editing.as_ref().map(|e| e.edit.clone()) else {
            return;
        };
        let (name_typed, blur) = match event {
            InlineNameEvent::Cancel => return self.stop_editing(true, window, cx),
            InlineNameEvent::Commit { name, blur } => (name.clone(), *blur),
        };
        let done = match edit {
            _ if name_typed.is_empty() => true,
            Edit::Rename(entry) if entry.name == name_typed => true,
            Edit::Rename(entry) => self.rename_to(&entry.path, &name_typed, window, cx),
            Edit::New { dir, folder } => self.create(&dir, &name_typed, folder, window, cx),
        };
        if done || blur {
            // Clicking away leaves focus where it went.
            self.stop_editing(!blur, window, cx);
        } else {
            name.update(cx, |name, cx| name.refuse(cx));
        }
    }

    fn stop_editing(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_none() {
            return;
        }
        self.rebuild_rows();
        if refocus {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// Creates `name` in `dir` and selects it; false, with a notification,
    /// when it can't.
    fn create(
        &mut self,
        dir: &Path,
        name: &str,
        folder: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(problem) = files::validate_name(name) {
            window.push_notification(problem, cx);
            return false;
        }
        let created = if folder {
            files::create_dir(dir, name)
        } else {
            files::create_file(dir, name)
        };
        match created {
            Ok(path) => {
                if dir != self.root {
                    self.expand(dir.to_path_buf(), cx);
                }
                self.selected = Some(path);
                self.refresh(cx);
                true
            }
            Err(e) => {
                window.push_notification(problem_message(name, &e), cx);
                false
            }
        }
    }

    fn rename_to(
        &mut self,
        from: &Path,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Err(problem) = files::validate_name(name) {
            window.push_notification(problem, cx);
            return false;
        }
        if from.file_name().is_some_and(|old| old == name) {
            return true;
        }
        match files::rename(from, name) {
            Ok(to) => {
                // Open folders inside it stay open.
                self.expanded = std::mem::take(&mut self.expanded)
                    .into_iter()
                    .map(|dir| match dir.strip_prefix(from) {
                        Ok(rest) if rest.as_os_str().is_empty() => to.clone(),
                        Ok(rest) => to.join(rest),
                        Err(_) => dir,
                    })
                    .collect();
                self.selected = Some(to.clone());
                cx.emit(FileExplorerEvent::Renamed {
                    from: from.to_path_buf(),
                    to,
                });
                self.refresh(cx);
                true
            }
            Err(e) => {
                window.push_notification(problem_message(name, &e), cx);
                false
            }
        }
    }

    /// Asks before moving `entry` to the Trash.
    fn confirm_trash(&mut self, entry: &Entry, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        let entry = entry.clone();
        window.open_movable_alert_dialog(cx, "Move to Trash?", move |alert, _, _| {
            let (this, path) = (this.clone(), entry.path.clone());
            alert
                .description(format!("“{}” will be moved to the Trash.", entry.name))
                .ok_text("Move to Trash")
                .ok_variant(ButtonVariant::Danger)
                .cancel_text("Cancel")
                .show_cancel(true)
                .on_ok(move |_, window, cx| {
                    this.update(cx, |this, cx| this.trash(path.clone(), window, cx))
                        .ok();
                    true
                })
        });
    }

    fn trash(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let trashed = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move { files::trash(&path) }
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                if let Err(e) = trashed {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    window
                        .push_notification(format!("Couldn't move “{name}” to the Trash: {e}"), cx);
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    fn copy_path(&self, path: &Path, relative: bool, cx: &mut App) {
        let path = match relative {
            true => path.strip_prefix(&self.root).unwrap_or(path),
            false => path,
        };
        cx.write_to_clipboard(ClipboardItem::new_string(
            path.to_string_lossy().into_owned(),
        ));
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A name being typed keeps its keys.
        if event.keystroke.modifiers.modified() || self.editing.is_some() {
            return;
        }
        let selected = self.selected_index();
        let entry = self.selected_entry();
        match (event.keystroke.key.as_str(), entry) {
            ("down", _) => {
                let ix = selected.map_or(0, |ix| ix + 1);
                self.select_index(ix.min(self.rows.len().saturating_sub(1)), cx);
            }
            ("up", _) => {
                let ix = selected.map_or(0, |ix| ix.saturating_sub(1));
                self.select_index(ix, cx);
            }
            ("right", Some(entry)) if entry.is_dir => self.expand(entry.path, cx),
            ("left", Some(entry)) => {
                if entry.is_dir && self.expanded.contains(&entry.path) {
                    self.toggle(&entry.path, cx);
                } else if let Some(parent) = entry.path.parent()
                    && let Some(ix) = self.rows.iter().position(|row| row.entry.path == parent)
                {
                    self.select_index(ix, cx);
                }
            }
            ("enter", Some(entry)) => self.open(&entry, cx),
            ("f2", Some(entry)) => self.rename(&entry, window, cx),
            ("delete" | "backspace", Some(entry)) => self.confirm_trash(&entry, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The context menu of `entry`'s row.
    fn row_menu(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let this = cx.entity().downgrade();
        let entry = entry.clone();
        move |menu, _, _| {
            let action =
                |f: fn(&mut FileExplorer, &Entry, &mut Window, &mut Context<FileExplorer>)| {
                    let (this, entry) = (this.clone(), entry.clone());
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| f(this, &entry, window, cx)).ok();
                    }
                };
            let menu = if entry.is_dir {
                menu.item(
                    PopupMenuItem::new("New file")
                        .icon(Icon::new(Lucide::FilePlus))
                        .on_click(action(|this, entry, window, cx| {
                            this.new_entry(entry.path.clone(), false, window, cx)
                        })),
                )
                .item(
                    PopupMenuItem::new("New folder")
                        .icon(Icon::new(Lucide::FolderPlus))
                        .on_click(action(|this, entry, window, cx| {
                            this.new_entry(entry.path.clone(), true, window, cx)
                        })),
                )
            } else {
                let path = entry.path.clone();
                menu.item(
                    PopupMenuItem::new("Open")
                        .icon(Icon::new(Lucide::FileText))
                        .on_click(action(|this, entry, _, cx| this.open(entry, cx))),
                )
                .item(
                    PopupMenuItem::new("Open in default app")
                        .icon(Icon::new(Lucide::ExternalLink))
                        .on_click(move |_, _, _| crate::launch::open_url(&path)),
                )
                .item(
                    PopupMenuItem::new("Attach to message")
                        .icon(Icon::new(Lucide::Paperclip))
                        .on_click(action(|_, entry, _, cx| {
                            cx.emit(FileExplorerEvent::Attach(entry.path.clone()))
                        })),
                )
            };
            let path = entry.path.clone();
            menu.separator()
                .item(
                    PopupMenuItem::new(crate::launch::REVEAL_LABEL)
                        .icon(Icon::new(Lucide::FolderOpen))
                        .on_click(move |_, _, _| crate::launch::reveal(&path)),
                )
                .item(
                    PopupMenuItem::new("Copy path")
                        .icon(Icon::new(Lucide::Copy))
                        .on_click(action(|this, entry, _, cx| {
                            this.copy_path(&entry.path, false, cx)
                        })),
                )
                .item(PopupMenuItem::new("Copy relative path").on_click(action(
                    |this, entry, _, cx| this.copy_path(&entry.path, true, cx),
                )))
                .separator()
                .item(
                    PopupMenuItem::new("Rename")
                        .icon(Icon::new(Lucide::Pencil))
                        .on_click(action(|this, entry, window, cx| {
                            this.rename(entry, window, cx)
                        })),
                )
                .item(
                    PopupMenuItem::new("Move to Trash…")
                        .icon(Icon::new(Lucide::Trash))
                        .on_click(action(|this, entry, window, cx| {
                            this.confirm_trash(entry, window, cx)
                        })),
                )
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let button = |id: &'static str, icon: Lucide, label: &'static str| {
            crate::design::button(id)
                .icon(icon)
                .xsmall()
                .ghost()
                .accessibility_label(label)
                .tooltip(label)
        };
        h_flex()
            .flex_shrink_0()
            .gap_1()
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
                    .child(self.root.to_string_lossy().into_owned()),
            )
            .child(
                button("files-new-file", Lucide::FilePlus, "New file").on_click(cx.listener(
                    |this, _, window, cx| this.new_entry(this.target_dir(), false, window, cx),
                )),
            )
            .child(
                button("files-new-folder", Lucide::FolderPlus, "New folder").on_click(cx.listener(
                    |this, _, window, cx| this.new_entry(this.target_dir(), true, window, cx),
                )),
            )
            .child(
                button("files-collapse", Lucide::ChevronsDownUp, "Collapse all")
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .child(
                button("files-refresh", Lucide::RefreshCw, "Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let rows = self.rows.clone();
        let theme = cx.theme().clone();
        rows[range]
            .iter()
            .map(|row| {
                let entry = &row.entry;
                let path = entry.path.clone();
                let editing = self.editing.as_ref().and_then(|editing| {
                    let here = match &editing.edit {
                        Edit::Rename(renamed) => !row.new && renamed.path == entry.path,
                        Edit::New { .. } => row.new,
                    };
                    here.then(|| editing.name.clone())
                });
                let is_editing = editing.is_some();
                let expanded = entry.is_dir && self.expanded.contains(&entry.path);
                let selected = self.selected.as_ref() == Some(&entry.path);
                let git = self.git.as_ref();
                let ignored = git.is_some_and(|g| g.is_ignored(&entry.path));
                let status = git.and_then(|g| g.status_of(&entry.path));
                let changes_inside = entry.is_dir
                    && status.is_none()
                    && git.is_some_and(|g| g.has_changes_inside(&entry.path));
                let (name_color, icon_color) = match (ignored, status) {
                    (true, _) => (
                        theme.muted_foreground.opacity(0.7),
                        theme.muted_foreground.opacity(0.7),
                    ),
                    (false, Some(status)) => (status_color(status, &theme), theme.muted_foreground),
                    (false, None) => (theme.foreground, theme.muted_foreground),
                };
                let id = SharedString::from(format!("files-row-{}", entry.path.to_string_lossy()));
                let chevron = div().flex_shrink_0().w(px(14.)).when(entry.is_dir, |d| {
                    d.child(
                        Icon::new(if expanded {
                            Lucide::ChevronDown
                        } else {
                            Lucide::ChevronRight
                        })
                        .xsmall()
                        .text_color(theme.muted_foreground),
                    )
                });
                let icon = Icon::new(match (entry.is_dir, expanded) {
                    (true, true) => Lucide::FolderOpen,
                    (true, false) => Lucide::Folder,
                    (false, _) => Lucide::File,
                })
                .xsmall()
                .text_color(icon_color);
                let badge = match (status, changes_inside) {
                    (Some(status), _) => Some(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .font_semibold()
                            .text_color(status_color(status, &theme))
                            .child(status.letter())
                            .into_any_element(),
                    ),
                    (None, true) => Some(
                        div()
                            .id(SharedString::from(format!(
                                "files-dot-{}",
                                path.to_string_lossy()
                            )))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(theme.warning)
                            .child("•")
                            .tooltip(|window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("Contains changes")
                                    .build(window, cx)
                            })
                            .into_any_element(),
                    ),
                    (None, false) => None,
                };
                h_flex()
                    .id(id)
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .gap_1p5()
                    .pl(px(8. + row.depth as f32 * INDENT))
                    .pr_3()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .whitespace_nowrap()
                    .when(selected, |d| d.bg(theme.sidebar_accent))
                    .when(!selected, |d| {
                        d.hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                    })
                    .child(chevron)
                    .child(icon)
                    .map(|d| match editing {
                        Some(name) => {
                            d.child(div().flex_1().min_w_0().h(px(ROW_HEIGHT - 2.)).child(name))
                        }
                        None => d
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(name_color)
                                    .child(entry.name.clone()),
                            )
                            .children(badge),
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener({
                            let path = path.clone();
                            move |this, _, _, cx| {
                                this.selected = Some(path.clone());
                                cx.notify();
                            }
                        }),
                    )
                    .on_click(cx.listener({
                        let entry = entry.clone();
                        move |this, event: &ClickEvent, window, cx| {
                            // Clicks in the name being typed are the input's.
                            if is_editing {
                                return;
                            }
                            window.focus(&this.focus_handle, cx);
                            this.selected = Some(entry.path.clone());
                            match (entry.is_dir, event.click_count()) {
                                (true, 1) => this.toggle(&entry.path, cx),
                                (false, 2) => this.open(&entry, cx),
                                _ => {}
                            }
                            cx.notify();
                        }
                    }))
                    .context_menu(self.row_menu(entry, cx))
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for FileExplorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::count(crate::perf::Counter::CanvasRender);
        self.drawn = Some(Instant::now());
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
        let body = match self.listings.get(&self.root) {
            _ if !self.loaded => note(String::new()),
            Some(Err(error)) => note(error.clone()),
            Some(Ok(entries)) if entries.is_empty() => note("This folder is empty".into()),
            _ => div()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list(
                        "files-rows",
                        self.rows.len(),
                        cx.processor(Self::render_rows),
                    )
                    .track_scroll(&self.scroll)
                    .size_full()
                    .px_1()
                    .py_1(),
                )
                .into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_h_0()
            .track_focus(&self.focus_handle)
            .key_context("FileExplorer")
            .on_key_down(cx.listener(Self::key_down))
            .child(self.toolbar(cx))
            .child(body)
    }
}

/// Lists `dirs` and reads git's view of `root`. Blocks.
fn load(root: &Path, dirs: Vec<PathBuf>) -> Snapshot {
    let listings = dirs
        .into_iter()
        .map(|dir| {
            let listing = files::list_dir(&dir);
            (dir, listing)
        })
        .collect();
    Snapshot {
        listings,
        git: GitState::load(root),
    }
}

/// The rows of the root's listing, with the open folders' entries under them.
fn rows(
    root: &Path,
    listings: &HashMap<PathBuf, Listing>,
    expanded: &HashSet<PathBuf>,
) -> Vec<Row> {
    fn walk(
        dir: &Path,
        depth: usize,
        listings: &HashMap<PathBuf, Listing>,
        expanded: &HashSet<PathBuf>,
        rows: &mut Vec<Row>,
    ) {
        let Some(Ok(entries)) = listings.get(dir) else {
            return;
        };
        for entry in entries {
            rows.push(Row {
                entry: entry.clone(),
                depth,
                new: false,
            });
            if entry.is_dir && expanded.contains(&entry.path) {
                walk(&entry.path, depth + 1, listings, expanded, rows);
            }
        }
    }
    let mut rows = Vec::new();
    walk(root, 0, listings, expanded, &mut rows);
    rows
}

/// The diff colors: green for new files, orange for edits, red for conflicts.
fn status_color(status: FileStatus, theme: &gpui_kit::component::Theme) -> Hsla {
    match status {
        FileStatus::Added | FileStatus::Untracked | FileStatus::Renamed => theme.success,
        FileStatus::Conflicted | FileStatus::Deleted => theme.danger,
        FileStatus::Modified => theme.warning,
    }
}

/// What to tell the user when `name` couldn't be created or renamed to.
fn problem_message(name: &str, error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => format!("“{name}” already exists."),
        _ => format!("Couldn't use “{name}”: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> Entry {
        let path = PathBuf::from(path);
        Entry {
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            path,
            is_dir,
        }
    }

    #[::core::prelude::v1::test]
    fn rows_follow_open_folders() {
        let listings = HashMap::from([
            (
                PathBuf::from("/r"),
                Ok(vec![
                    entry("/r/src", true),
                    entry("/r/docs", true),
                    entry("/r/a.md", false),
                ]),
            ),
            (
                PathBuf::from("/r/src"),
                Ok(vec![
                    entry("/r/src/deep", true),
                    entry("/r/src/lib.rs", false),
                ]),
            ),
            (
                PathBuf::from("/r/src/deep"),
                Ok(vec![entry("/r/src/deep/x.rs", false)]),
            ),
            (PathBuf::from("/r/docs"), Err("denied".into())),
        ]);
        let summary = |expanded: &[&str]| {
            let expanded = expanded.iter().map(PathBuf::from).collect();
            rows(Path::new("/r"), &listings, &expanded)
                .into_iter()
                .map(|row| (row.entry.path.to_string_lossy().into_owned(), row.depth))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            summary(&[]),
            [
                ("/r/src".into(), 0),
                ("/r/docs".into(), 0),
                ("/r/a.md".into(), 0)
            ]
        );
        assert_eq!(
            summary(&["/r/src", "/r/src/deep", "/r/docs"]),
            [
                ("/r/src".into(), 0),
                ("/r/src/deep".into(), 1),
                ("/r/src/deep/x.rs".into(), 2),
                ("/r/src/lib.rs".into(), 1),
                ("/r/docs".into(), 0),
                ("/r/a.md".into(), 0),
            ]
        );
        // A closed parent hides its open folders.
        assert_eq!(summary(&["/r/src/deep"]).len(), 3);
    }

    /// Drives a real explorer; apart from the tests above so that `#[test]`
    /// isn't GPUI's.
    mod ui {
        use gpui_kit::{AppContext as _, Entity, VisualTestContext};

        use super::super::{FileExplorer, POLL};

        /// A repository with a change, an untracked file and an ignored folder.
        fn repo() -> tempfile::TempDir {
            use crate::git::git;
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path();
            for args in [
                &["init", "-q", "-b", "main"][..],
                &["config", "user.email", "t@example.com"],
                &["config", "user.name", "T"],
                &["config", "commit.gpgsign", "false"],
            ] {
                git(path, args).unwrap();
            }
            std::fs::create_dir_all(path.join("src")).unwrap();
            std::fs::write(path.join("src/main.rs"), "fn main() {}\n").unwrap();
            std::fs::write(path.join(".gitignore"), "target/\n").unwrap();
            git(path, &["add", "."]).unwrap();
            git(path, &["commit", "-q", "-m", "init"]).unwrap();
            std::fs::write(path.join("src/main.rs"), "fn main() { run() }\n").unwrap();
            std::fs::create_dir_all(path.join("target/debug")).unwrap();
            std::fs::write(path.join("notes.md"), "# Notes\n").unwrap();
            dir
        }

        fn summary(
            explorer: &Entity<FileExplorer>,
            cx: &mut gpui_kit::VisualTestContext,
        ) -> Vec<(String, Option<&'static str>, bool)> {
            explorer.read_with(cx, |e, _| e.row_summary())
        }

        fn row(
            name: &str,
            status: Option<&'static str>,
            ignored: bool,
        ) -> (String, Option<&'static str>, bool) {
            (name.to_string(), status, ignored)
        }

        #[gpui_kit::test]
        fn shows_status_and_follows_the_disk(cx: &mut gpui_kit::TestAppContext) {
            use gpui_kit::test::TestWindowExt as _;
            cx.update(|cx| {
                gpui_kit::init(cx);
                crate::design::init(cx);
            });
            let repo = repo();
            let root = repo.path().to_path_buf();
            let mut explorer = None;
            let (_, cx) = cx.add_window_view(|window, cx| {
                let view = cx.new(|cx| FileExplorer::new(root.clone(), cx));
                explorer = Some(view.clone());
                gpui_kit::base::Root::new(view, window, cx)
            });
            let explorer = explorer.unwrap();
            let settle = |cx: &mut gpui_kit::VisualTestContext| {
                cx.run_until_parked();
                cx.update(|window, cx| window.render_frame(cx));
            };
            settle(cx);
            assert_eq!(
                summary(&explorer, cx),
                [
                    row("src/", None, false),
                    row("target/", None, true),
                    row(".gitignore", None, false),
                    row("notes.md", Some("U"), false),
                ]
            );

            explorer.update(cx, |e, cx| e.toggle_folder(&root.join("src"), cx));
            settle(cx);
            assert_eq!(
                summary(&explorer, cx)[1],
                row("src/main.rs", Some("M"), false)
            );

            // A file written meanwhile shows up on the next poll.
            std::fs::write(root.join("src/lib.rs"), "").unwrap();
            cx.executor().advance_clock(POLL);
            settle(cx);
            assert_eq!(
                summary(&explorer, cx)[1],
                row("src/lib.rs", Some("U"), false)
            );

            // Creating and renaming select what they made.
            explorer.update_in(cx, |e, window, cx| {
                assert!(e.create(&root.join("src"), "new.rs", false, window, cx));
                assert!(!e.create(&root.join("src"), "new.rs", false, window, cx));
                assert!(!e.create(&root, "a/b", true, window, cx));
            });
            settle(cx);
            assert!(root.join("src/new.rs").is_file());
            assert_eq!(
                explorer.read_with(cx, |e, _| e.selected.clone()),
                Some(root.join("src/new.rs"))
            );
            explorer.update_in(cx, |e, window, cx| {
                assert!(e.rename_to(&root.join("src"), "app", window, cx));
            });
            settle(cx);
            let rows = summary(&explorer, cx);
            assert_eq!(rows[0], row("app/", Some("U"), false));
            // The renamed folder stays open.
            assert!(rows.contains(&row("app/new.rs", Some("U"), false)));

            // The arrow keys move the selection and close folders.
            explorer.update_in(cx, |e, window, cx| {
                e.selected = None;
                window.focus(&e.focus_handle, cx);
            });
            cx.simulate_keystrokes("down down");
            let selected =
                |cx: &mut VisualTestContext| explorer.read_with(cx, |e, _| e.selected.clone());
            assert_eq!(selected(cx), Some(root.join("app/lib.rs")));
            cx.simulate_keystrokes("left");
            assert_eq!(selected(cx), Some(root.join("app")));
            cx.simulate_keystrokes("left");
            settle(cx);
            assert_eq!(summary(&explorer, cx).len(), 4);

            // F2 names the selected file in its row, the part before the
            // extension selected; Enter renames it.
            explorer.update_in(cx, |e, window, cx| {
                e.selected = Some(root.join("notes.md"));
                window.focus(&e.focus_handle, cx);
            });
            cx.simulate_keystrokes("f2");
            settle(cx);
            let editing = |cx: &mut VisualTestContext| {
                explorer.read_with(cx, |e, cx| {
                    e.editing
                        .as_ref()
                        .map(|editing| editing.name.read(cx).input().read(cx).selected_range())
                })
            };
            assert_eq!(editing(cx), Some(0..5));
            cx.simulate_input("todo");
            cx.simulate_keystrokes("enter");
            settle(cx);
            assert!(root.join("todo.md").is_file());
            assert_eq!(editing(cx), None);

            // Esc leaves the name as it was.
            cx.simulate_keystrokes("f2");
            cx.simulate_input("later");
            cx.simulate_keystrokes("escape");
            settle(cx);
            assert!(root.join("todo.md").is_file());
            assert_eq!(editing(cx), None);

            // A new file is named in a row at the top of its folder; a taken
            // name keeps the row open.
            explorer.update_in(cx, |e, window, cx| {
                e.new_entry(root.clone(), false, window, cx)
            });
            settle(cx);
            assert!(explorer.read_with(cx, |e, _| e.rows[0].new));
            cx.simulate_input("todo.md");
            cx.simulate_keystrokes("enter");
            settle(cx);
            assert!(editing(cx).is_some());
            cx.simulate_keystrokes("backspace backspace backspace");
            cx.simulate_keystrokes("enter");
            settle(cx);
            assert!(root.join("todo").is_file());
            assert_eq!(editing(cx), None);
            assert!(explorer.read_with(cx, |e, _| !e.rows.iter().any(|row| row.new)));
        }
    }
}
