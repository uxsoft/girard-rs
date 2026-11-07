//! The canvas: tool tabs in the collapsible right-hand panel, kept per
//! project. Diff tabs show a checkout's uncommitted changes, Files tabs browse
//! its folder, Markdown tabs show a document or picture, Editor tabs edit a
//! text file, To-dos tabs show the open session's task list, Browser tabs
//! show web pages, Terminal tabs run a shell and Processes tabs list what
//! the project's tickets and sessions have running.

use std::path::{Path, PathBuf};

pub mod browser;
pub mod diff;
pub mod diff_viewer;
pub mod file_editor;
pub mod file_explorer;
pub mod files;
pub mod findings_panel;
pub mod markdown_viewer;
pub mod processes;
pub mod terminal;
pub mod todo_panel;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, v_flex};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasTool {
    Diff,
    Files,
    Markdown,
    Todos,
    Browser,
    Terminal,
    Processes,
    /// A text file being edited. Not offered as a new tab: it opens from
    /// Files.
    Editor,
    /// The open session's code review findings. Not offered as a new tab:
    /// it opens when an agent reports findings.
    Findings,
}

impl CanvasTool {
    pub const ALL: [Self; 7] = [
        Self::Diff,
        Self::Files,
        Self::Markdown,
        Self::Todos,
        Self::Browser,
        Self::Terminal,
        Self::Processes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Diff => "Diff",
            Self::Files => "Files",
            Self::Markdown => "Markdown",
            Self::Todos => "To-dos",
            Self::Browser => "Browser",
            Self::Terminal => "Terminal",
            Self::Processes => "Processes",
            Self::Editor => "Editor",
            Self::Findings => "Findings",
        }
    }

    /// Whether a second tab may show what one of this tool's tabs shows. A
    /// task list, process list and findings list are one per scope; two
    /// views of one file would each keep their own unsaved edits.
    pub fn duplicable(self) -> bool {
        matches!(
            self,
            Self::Diff | Self::Files | Self::Browser | Self::Terminal
        )
    }

    pub fn icon(self) -> Icon {
        Icon::new(match self {
            Self::Diff => Lucide::GitCompare,
            Self::Files => Lucide::FolderTree,
            Self::Markdown => Lucide::FileText,
            Self::Todos => Lucide::ListChecks,
            Self::Browser => Lucide::Globe,
            Self::Terminal => Lucide::SquareTerminal,
            Self::Processes => Lucide::Activity,
            Self::Editor => Lucide::FileCode,
            Self::Findings => Lucide::Search,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanvasTab {
    pub id: String,
    pub tool: CanvasTool,
    /// The file the tab shows, the checkout a diff shows, the folder a file
    /// explorer shows, or the directory a terminal starts in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// The page a browser tab shows, reopened after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The agent session that opened a browser tab; it may drive the page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

impl CanvasTab {
    /// The file's name, a page's host, else the tool's; a diff is always
    /// called "Diff", a file explorer "Files", a task list "To-dos", a
    /// process list "Processes" and code review findings "Findings".
    pub fn label(&self) -> SharedString {
        if matches!(
            self.tool,
            CanvasTool::Diff
                | CanvasTool::Files
                | CanvasTool::Todos
                | CanvasTool::Processes
                | CanvasTool::Findings
        ) {
            return self.tool.label().into();
        }
        if self.tool == CanvasTool::Browser {
            return self
                .url
                .as_deref()
                .and_then(browser::url_host)
                .map(|host| SharedString::from(host.to_string()))
                .unwrap_or_else(|| self.tool.label().into());
        }
        self.path
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned().into())
            .unwrap_or_else(|| self.tool.label().into())
    }
}

/// The open tabs of one scope (a project, or a session outside one).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasTabs {
    /// Terminal tabs are left out when saved: their shells end with the app.
    #[serde(default, serialize_with = "serialize_persisted")]
    pub tabs: Vec<CanvasTab>,
    #[serde(default)]
    pub active: Option<String>,
}

impl CanvasTabs {
    /// Appends a tab for `tool` and activates it.
    pub fn add(&mut self, tool: CanvasTool) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.tabs.push(CanvasTab {
            id: id.clone(),
            tool,
            path: None,
            url: None,
            owner: None,
        });
        self.active = Some(id.clone());
        id
    }

    /// Appends a tab for `tool` showing `path` and activates it.
    pub fn add_at(&mut self, tool: CanvasTool, path: PathBuf) -> String {
        let id = self.add(tool);
        if let Some(tab) = self.tabs.last_mut() {
            tab.path = Some(path);
        }
        id
    }

    /// Appends a browser tab showing `url`, opened by agent session `owner`
    /// (else the user), and activates it when `activate`.
    pub fn add_browser(&mut self, url: String, owner: Option<String>, activate: bool) -> String {
        let active = self.active.clone();
        let id = self.add(CanvasTool::Browser);
        if let Some(tab) = self.tabs.last_mut() {
            tab.url = Some(url);
            tab.owner = owner;
        }
        if !activate {
            self.active = active;
        }
        id
    }

    /// Appends a tab for `tool`, leaving the active one as it is, unless one
    /// is open already; returns whether it added one.
    pub fn ensure(&mut self, tool: CanvasTool) -> bool {
        if self.tabs.iter().any(|t| t.tool == tool) {
            return false;
        }
        let active = self.active.clone();
        self.add(tool);
        self.active = active;
        true
    }

    /// Appends a terminal tab starting in `cwd` and activates it.
    pub fn add_terminal(&mut self, cwd: PathBuf) -> String {
        self.add_at(CanvasTool::Terminal, cwd)
    }

    /// Activates the tab showing `path` in `tool`, appending one if there is
    /// none.
    pub fn open_file(&mut self, tool: CanvasTool, path: PathBuf) -> String {
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.tool == tool && t.path.as_ref() == Some(&path))
        {
            let id = tab.id.clone();
            self.active = Some(id.clone());
            return id;
        }
        self.add_at(tool, path)
    }

    pub fn select(&mut self, id: &str) {
        if self.tabs.iter().any(|t| t.id == id) {
            self.active = Some(id.to_string());
        }
    }

    /// Closes a tab; closing the active one activates its right neighbour,
    /// else its left one.
    pub fn close(&mut self, id: &str) {
        let Some(ix) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.tabs.remove(ix);
        if self.active.as_deref() == Some(id) {
            self.active = self
                .tabs
                .get(ix)
                .or_else(|| ix.checked_sub(1).and_then(|i| self.tabs.get(i)))
                .map(|t| t.id.clone());
        }
    }

    /// Opens a copy of tab `id` right after it and activates it, when its
    /// tool allows copies. A copied page is the user's, whoever opened the
    /// original; a copied terminal starts where the original did.
    pub fn duplicate(&mut self, id: &str) -> Option<String> {
        let ix = self.tabs.iter().position(|t| t.id == id)?;
        let original = &self.tabs[ix];
        if !original.tool.duplicable() {
            return None;
        }
        let mut copy = original.clone();
        copy.id = uuid::Uuid::new_v4().to_string();
        if copy.tool == CanvasTool::Browser {
            copy.owner = None;
        }
        let copy_id = copy.id.clone();
        self.tabs.insert(ix + 1, copy);
        self.active = Some(copy_id.clone());
        Some(copy_id)
    }

    /// The tabs a bulk close asked on tab `id` takes.
    pub fn closing(&self, id: &str, which: Closing) -> Vec<String> {
        let Some(ix) = self.tabs.iter().position(|t| t.id == id) else {
            return Vec::new();
        };
        self.tabs
            .iter()
            .enumerate()
            .filter(|(i, _)| match which {
                Closing::Others => *i != ix,
                Closing::Right => *i > ix,
                Closing::All => true,
            })
            .map(|(_, t)| t.id.clone())
            .collect()
    }

    /// Closes tabs `ids`. When the active tab goes, `anchor` takes over if it
    /// stays open.
    pub fn close_tabs(&mut self, ids: &[String], anchor: &str) {
        let active_closed = self
            .active
            .as_ref()
            .is_some_and(|active| ids.contains(active));
        for id in ids {
            self.close(id);
        }
        if active_closed {
            self.select(anchor);
        }
    }

    /// The active tab, or the first when the stored one is gone.
    pub fn active_tab(&self) -> Option<&CanvasTab> {
        self.active
            .as_deref()
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
            .or(self.tabs.first())
    }
}

/// Which tabs a bulk close takes, besides or including the one it was asked
/// on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// All but that tab.
    Others,
    /// Those after it.
    Right,
    /// Every tab.
    All,
}

/// The tabs a scope closed lately, newest last, so they can be reopened.
/// Kept only while the app runs.
#[derive(Clone, Debug, Default)]
pub struct ClosedTabs(Vec<CanvasTab>);

impl ClosedTabs {
    /// How many closed tabs are remembered.
    const CAP: usize = 20;

    pub fn push(&mut self, tab: CanvasTab) {
        if self.0.len() == Self::CAP {
            self.0.remove(0);
        }
        self.0.push(tab);
    }

    pub fn pop(&mut self) -> Option<CanvasTab> {
        self.0.pop()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The tool a file opens in: documents and pictures in Markdown, other
/// files in the editor.
pub fn tool_for_file(path: &Path) -> CanvasTool {
    if markdown_viewer::renders(path) {
        CanvasTool::Markdown
    } else {
        CanvasTool::Editor
    }
}

/// Writes the tabs that outlive the app.
fn serialize_persisted<S: serde::Serializer>(
    tabs: &[CanvasTab],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(tabs.iter().filter(|t| t.tool != CanvasTool::Terminal))
}

/// Stands in for a Markdown tab without a file, or for a tool with no
/// session or board to show.
pub fn placeholder(tool: CanvasTool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let note = match tool {
        CanvasTool::Markdown => "Agents open Markdown files here",
        CanvasTool::Todos => "Open a session to see its to-dos",
        CanvasTool::Diff => "Open a session or board to see its changes",
        CanvasTool::Files => "Open a session or board to see its files",
        CanvasTool::Browser => "Open a session or board to browse",
        CanvasTool::Terminal => "Open a session or board to start a shell",
        CanvasTool::Processes => "Open a session or board to see its processes",
        CanvasTool::Editor => "Open a file from Files to edit it",
        CanvasTool::Findings => "Open a session to see its code review findings",
    };
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .child(tool.icon().size(px(32.)).text_color(theme.muted_foreground))
        .child(div().font_semibold().child(tool.label()))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(note),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(n: usize) -> (CanvasTabs, Vec<String>) {
        let mut tabs = CanvasTabs::default();
        let ids = (0..n).map(|_| tabs.add(CanvasTool::Diff)).collect();
        (tabs, ids)
    }

    #[::core::prelude::v1::test]
    fn adding_activates_and_allows_duplicates() {
        let (tabs, ids) = tabs(2);
        assert_eq!(tabs.tabs.len(), 2);
        assert_ne!(ids[0], ids[1]);
        assert_eq!(tabs.active_tab().unwrap().id, ids[1]);
    }

    #[::core::prelude::v1::test]
    fn ensuring_a_tool_adds_one_tab_without_activating_it() {
        let (mut tabs, ids) = tabs(1);
        assert!(tabs.ensure(CanvasTool::Todos));
        assert!(!tabs.ensure(CanvasTool::Todos));
        assert_eq!(tabs.tabs.len(), 2);
        assert_eq!(tabs.active_tab().unwrap().id, ids[0]);

        let mut empty = CanvasTabs::default();
        assert!(empty.ensure(CanvasTool::Todos));
        assert_eq!(empty.active_tab().unwrap().tool, CanvasTool::Todos);
    }

    #[::core::prelude::v1::test]
    fn todos_tabs_are_saved() {
        let mut tabs = CanvasTabs::default();
        tabs.add(CanvasTool::Todos);
        let json = serde_json::to_string(&tabs).unwrap();
        assert!(json.contains(r#""tool":"todos""#), "{json}");
        assert_eq!(serde_json::from_str::<CanvasTabs>(&json).unwrap(), tabs);
    }

    #[::core::prelude::v1::test]
    fn select_ignores_unknown_ids() {
        let (mut tabs, ids) = tabs(2);
        tabs.select(&ids[0]);
        assert_eq!(tabs.active.as_deref(), Some(ids[0].as_str()));
        tabs.select("missing");
        assert_eq!(tabs.active.as_deref(), Some(ids[0].as_str()));
    }

    #[::core::prelude::v1::test]
    fn closing_the_active_tab_activates_a_neighbour() {
        let (mut tabs, ids) = tabs(3);
        tabs.select(&ids[1]);
        tabs.close(&ids[1]);
        assert_eq!(tabs.active.as_deref(), Some(ids[2].as_str()));
        tabs.close(&ids[2]);
        assert_eq!(tabs.active.as_deref(), Some(ids[0].as_str()));
        tabs.close(&ids[0]);
        assert!(tabs.active.is_none());
        assert!(tabs.active_tab().is_none());
    }

    #[::core::prelude::v1::test]
    fn closing_an_inactive_tab_keeps_the_active_one() {
        let (mut tabs, ids) = tabs(3);
        tabs.close(&ids[0]);
        assert_eq!(tabs.active.as_deref(), Some(ids[2].as_str()));
        assert_eq!(tabs.tabs.len(), 2);
    }

    #[::core::prelude::v1::test]
    fn duplicating_inserts_an_active_copy_after_the_original() {
        let (mut tabs, ids) = tabs(3);
        let copy = tabs.duplicate(&ids[0]).unwrap();
        assert_ne!(copy, ids[0]);
        assert_eq!(tabs.tabs.len(), 4);
        assert_eq!(tabs.tabs[1].id, copy);
        assert_eq!(tabs.tabs[1].tool, CanvasTool::Diff);
        assert_eq!(tabs.active.as_deref(), Some(copy.as_str()));
        assert_eq!(tabs.duplicate("missing"), None);
    }

    #[::core::prelude::v1::test]
    fn duplicated_pages_are_the_users_and_terminals_keep_their_owner() {
        let mut tabs = CanvasTabs::default();
        let page = tabs.add_browser("https://a.test/".into(), Some("s1".into()), true);
        let copy = tabs.duplicate(&page).unwrap();
        let copy = tabs.tabs.iter().find(|t| t.id == copy).unwrap();
        assert_eq!(copy.url.as_deref(), Some("https://a.test/"));
        assert_eq!(copy.owner, None);

        let shell = tabs.add_terminal(PathBuf::from("/r"));
        tabs.tabs.last_mut().unwrap().owner = Some("s1".into());
        let copy = tabs.duplicate(&shell).unwrap();
        let copy = tabs.tabs.iter().find(|t| t.id == copy).unwrap();
        assert_eq!(copy.path.as_deref(), Some(Path::new("/r")));
        assert_eq!(copy.owner.as_deref(), Some("s1"));
    }

    #[::core::prelude::v1::test]
    fn single_and_file_tabs_are_not_duplicated() {
        let mut tabs = CanvasTabs::default();
        let todos = tabs.add(CanvasTool::Todos);
        let file = tabs.open_file(CanvasTool::Editor, PathBuf::from("/r/a.rs"));
        assert_eq!(tabs.duplicate(&todos), None);
        assert_eq!(tabs.duplicate(&file), None);
        assert_eq!(tabs.tabs.len(), 2);
        assert!(!CanvasTool::Markdown.duplicable());
        assert!(!CanvasTool::Processes.duplicable());
        assert!(!CanvasTool::Findings.duplicable());
    }

    #[::core::prelude::v1::test]
    fn bulk_closes_pick_their_tabs() {
        let (tabs, ids) = tabs(3);
        let pick = |id: &str, which| tabs.closing(id, which);
        assert_eq!(
            pick(&ids[0], Closing::Others),
            [ids[1].clone(), ids[2].clone()]
        );
        assert_eq!(
            pick(&ids[1], Closing::Others),
            [ids[0].clone(), ids[2].clone()]
        );
        assert_eq!(
            pick(&ids[0], Closing::Right),
            [ids[1].clone(), ids[2].clone()]
        );
        assert_eq!(pick(&ids[1], Closing::Right), [ids[2].clone()]);
        assert!(pick(&ids[2], Closing::Right).is_empty());
        assert_eq!(pick(&ids[2], Closing::All), ids);
        assert!(pick("missing", Closing::All).is_empty());
    }

    #[::core::prelude::v1::test]
    fn bulk_closing_the_active_tab_activates_the_anchor() {
        // The last tab is active; closing those right of the first leaves it.
        let (mut right, ids) = tabs(3);
        let closing = right.closing(&ids[0], Closing::Right);
        right.close_tabs(&closing, &ids[0]);
        assert_eq!(right.tabs.len(), 1);
        assert_eq!(right.active.as_deref(), Some(ids[0].as_str()));

        // An active tab that stays open stays active.
        let (mut some, ids) = tabs(3);
        some.close_tabs(&ids[1..2], &ids[0]);
        assert_eq!(some.active.as_deref(), Some(ids[2].as_str()));

        let all = some.closing(&ids[0], Closing::All);
        some.close_tabs(&all, &ids[0]);
        assert!(some.tabs.is_empty());
        assert!(some.active.is_none());
    }

    #[::core::prelude::v1::test]
    fn closed_tabs_reopen_newest_first_and_are_capped() {
        let (tabs, _) = tabs(ClosedTabs::CAP + 2);
        let mut closed = ClosedTabs::default();
        assert!(closed.is_empty());
        for tab in &tabs.tabs {
            closed.push(tab.clone());
        }
        let reopened: Vec<_> = std::iter::from_fn(|| closed.pop()).collect();
        assert_eq!(reopened.len(), ClosedTabs::CAP);
        assert_eq!(reopened[0].id, tabs.tabs.last().unwrap().id);
        assert_eq!(reopened.last().unwrap().id, tabs.tabs[2].id);
        assert!(closed.is_empty());
    }

    #[::core::prelude::v1::test]
    fn opening_a_file_reuses_its_tab() {
        let (mut tabs, ids) = tabs(1);
        let a = tabs.open_file(CanvasTool::Markdown, PathBuf::from("/r/a.md"));
        let b = tabs.open_file(CanvasTool::Markdown, PathBuf::from("/r/b.md"));
        assert_eq!(tabs.tabs.len(), 3);
        assert_eq!(tabs.active.as_deref(), Some(b.as_str()));
        assert_eq!(
            tabs.open_file(CanvasTool::Markdown, PathBuf::from("/r/a.md")),
            a
        );
        assert_eq!(tabs.tabs.len(), 3);
        assert_eq!(tabs.active.as_deref(), Some(a.as_str()));
        assert_eq!(tabs.tabs[1].label(), "a.md");
        assert_eq!(tabs.tabs[0].id, ids[0]);
        assert_eq!(tabs.tabs[0].label(), "Diff");
    }

    #[::core::prelude::v1::test]
    fn tabs_saved_without_a_path_still_load() {
        let tab: CanvasTab = serde_json::from_str(r#"{ "id": "t", "tool": "markdown" }"#).unwrap();
        assert_eq!(tab.path, None);
        let json = serde_json::to_string(&tab).unwrap();
        assert!(!json.contains("path"));
    }

    #[::core::prelude::v1::test]
    fn terminal_tabs_are_not_saved() {
        let (mut tabs, ids) = tabs(1);
        let terminal = tabs.add_terminal(PathBuf::from("/r"));
        assert_eq!(tabs.active.as_deref(), Some(terminal.as_str()));
        assert_eq!(tabs.tabs[1].path.as_deref(), Some(Path::new("/r")));
        assert_eq!(tabs.tabs[1].label(), "r");
        let saved: CanvasTabs =
            serde_json::from_str(&serde_json::to_string(&tabs).unwrap()).unwrap();
        assert_eq!(saved.tabs.len(), 1);
        assert_eq!(saved.tabs[0].id, ids[0]);
        // The stored active id is gone, so the first tab shows.
        assert_eq!(saved.active_tab().unwrap().id, ids[0]);
        assert!(CanvasTool::ALL.contains(&CanvasTool::Terminal));
    }

    #[::core::prelude::v1::test]
    fn diff_tabs_are_saved_with_their_checkout() {
        let mut tabs = CanvasTabs::default();
        let id = tabs.add_at(CanvasTool::Diff, PathBuf::from("/r/worktree"));
        assert_eq!(tabs.tabs[0].label(), "Diff");
        let saved: CanvasTabs =
            serde_json::from_str(&serde_json::to_string(&tabs).unwrap()).unwrap();
        assert_eq!(saved.active_tab().unwrap().id, id);
        assert_eq!(
            saved.tabs[0].path.as_deref(),
            Some(Path::new("/r/worktree"))
        );
    }

    #[::core::prelude::v1::test]
    fn processes_tabs_are_offered_once_and_saved() {
        assert_eq!(CanvasTool::ALL.last(), Some(&CanvasTool::Processes));
        let mut tabs = CanvasTabs::default();
        assert!(tabs.ensure(CanvasTool::Processes));
        assert!(!tabs.ensure(CanvasTool::Processes));
        assert_eq!(tabs.tabs[0].label(), "Processes");
        let saved: CanvasTabs =
            serde_json::from_str(&serde_json::to_string(&tabs).unwrap()).unwrap();
        assert_eq!(saved.tabs[0].tool, CanvasTool::Processes);
        assert_eq!(
            serde_json::to_string(&CanvasTool::Processes).unwrap(),
            "\"processes\""
        );
    }

    #[::core::prelude::v1::test]
    fn files_open_in_the_viewer_or_the_editor() {
        assert_eq!(
            tool_for_file(Path::new("/r/README.md")),
            CanvasTool::Markdown
        );
        assert_eq!(
            tool_for_file(Path::new("/r/logo.PNG")),
            CanvasTool::Markdown
        );
        assert_eq!(
            tool_for_file(Path::new("/r/src/main.rs")),
            CanvasTool::Editor
        );
        assert_eq!(
            tool_for_file(Path::new("/r/Dockerfile")),
            CanvasTool::Editor
        );
        assert!(!CanvasTool::ALL.contains(&CanvasTool::Editor));
        assert_eq!(
            serde_json::to_string(&CanvasTool::Editor).unwrap(),
            "\"editor\""
        );
    }

    #[::core::prelude::v1::test]
    fn files_tabs_are_saved_with_their_folder() {
        let mut tabs = CanvasTabs::default();
        let id = tabs.add_at(CanvasTool::Files, PathBuf::from("/r/worktree"));
        assert_eq!(tabs.tabs[0].label(), "Files");
        let saved: CanvasTabs =
            serde_json::from_str(&serde_json::to_string(&tabs).unwrap()).unwrap();
        assert_eq!(saved.active_tab().unwrap().id, id);
        assert_eq!(saved.tabs[0].tool, CanvasTool::Files);
        assert_eq!(
            saved.tabs[0].path.as_deref(),
            Some(Path::new("/r/worktree"))
        );
    }

    #[::core::prelude::v1::test]
    fn browser_tabs_are_saved_with_their_page_and_owner() {
        let mut tabs = CanvasTabs::default();
        let first = tabs.add_browser("https://example.com/a".into(), None, true);
        let agent = tabs.add_browser("about:blank".into(), Some("s1".into()), false);
        assert_eq!(tabs.active.as_deref(), Some(first.as_str()));
        assert_eq!(tabs.tabs[0].label(), "example.com");
        assert_eq!(tabs.tabs[1].label(), "Browser");
        let saved: CanvasTabs =
            serde_json::from_str(&serde_json::to_string(&tabs).unwrap()).unwrap();
        assert_eq!(saved.tabs.len(), 2);
        assert_eq!(saved.tabs[0].url.as_deref(), Some("https://example.com/a"));
        assert_eq!(saved.tabs[0].owner, None);
        assert_eq!(saved.tabs[1].id, agent);
        assert_eq!(saved.tabs[1].owner.as_deref(), Some("s1"));
        let json = serde_json::to_string(&CanvasTabs::default().tabs).unwrap();
        assert!(!json.contains("owner"));
    }

    #[::core::prelude::v1::test]
    fn tools_serialize_in_snake_case() {
        assert_eq!(
            serde_json::to_string(&CanvasTool::Markdown).unwrap(),
            r#""markdown""#
        );
    }
}
