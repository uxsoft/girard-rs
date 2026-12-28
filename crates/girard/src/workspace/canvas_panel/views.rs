//! The views behind canvas tabs: terminals, browsers, files, diffs and findings.

use super::*;

impl Workspace {
    /// The shell of terminal tab `id`, started in `cwd` (else the home
    /// folder) when it has none yet. It closes its tab when it exits.
    pub(in crate::workspace) fn terminal_view(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        self.terminal_view_with_env(id, cwd, Vec::new(), cx)
    }

    /// [`Self::terminal_view`], whose shell gets `env`.
    pub(in crate::workspace) fn terminal_view_with_env(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        env: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) -> Entity<TerminalView> {
        if let Some(terminal) = self.canvas.terminals.get(id) {
            return terminal.view.clone();
        }
        let cwd = cwd
            .map(Path::to_path_buf)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        let owner = self
            .settings
            .ui
            .canvas_tabs
            .values()
            .flat_map(|tabs| &tabs.tabs)
            .find(|tab| tab.id == id)
            .and_then(|tab| tab.owner.clone());
        let container = owner
            .and_then(|owner| {
                self.sessions
                    .iter()
                    .find(|s| s.read(cx).record.id == owner)
                    .cloned()
            })
            .and_then(|session| self.session_container(&session, cx));
        let view = match container {
            Some(spec) => {
                let sandbox = spec.sandbox_name.clone();
                let prepare = crate::containers::sessions::prepare(spec, cx);
                cx.new(|cx| TerminalView::in_container(&cwd, &sandbox, env, prepare, cx))
            }
            None => cx.new(|cx| TerminalView::with_env(&cwd, env, cx)),
        };
        let tab = id.to_string();
        let events = cx.subscribe(
            &view,
            move |this, _, event: &TerminalEvent, cx| match event {
                TerminalEvent::TitleChanged => cx.notify(),
                TerminalEvent::Exited => this.drop_canvas_tab(&tab, cx),
            },
        );
        self.canvas
            .terminals
            .insert(id.to_string(), TabView::new(view.clone(), events));
        view
    }

    /// The container `session` runs in, when its agent has a sandbox.
    pub(in crate::workspace) fn session_container(
        &self,
        session: &Entity<Session>,
        cx: &App,
    ) -> Option<crate::containers::ContainerSpec> {
        self.container_spec(session, cx)?.ok()
    }

    /// Whether `session`'s agent is confined to a container, for what Girard
    /// does on its behalf: one it runs in now, though its agent or sandbox
    /// was changed or deleted since, or one it is meant for but can't get.
    pub(in crate::workspace) fn is_sandboxed(&self, session: &Entity<Session>, cx: &App) -> bool {
        session.read(cx).in_container() || self.container_spec(session, cx).is_some()
    }

    /// The container of `session`'s agent, or why its sandbox can't be used.
    fn container_spec(
        &self,
        session: &Entity<Session>,
        cx: &App,
    ) -> Option<Result<crate::containers::ContainerSpec, String>> {
        let r = &session.read(cx).record;
        let agent = crate::agents::try_hub(cx)?
            .read(cx)
            .get(r.setup.agent.as_deref()?)?
            .clone();
        crate::agents::container_spec(
            &agent,
            &crate::sandboxes::current(cx),
            r.setup.harness,
            &r.id,
            &r.cwd,
        )
    }

    /// The explorer of Files tab `id`, showing `dir`.
    /// The viewer of Diff tab `id`, which shows the checkout at `dir`.
    pub(super) fn diff_viewer(
        &mut self,
        id: &str,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DiffViewer> {
        if let Some(tab) = self.canvas.diff_viewers.get(id) {
            return tab.view.clone();
        }
        let target = self.merge_target(&dir);
        let viewer = cx.new(|cx| DiffViewer::new(dir, target, cx));
        let events = cx.subscribe_in(
            &viewer,
            window,
            |this, _, event: &DiffViewerEvent, window, cx| match event {
                DiffViewerEvent::Open(path) => {
                    let path = path.clone();
                    this.update_canvas_tabs(cx, |tabs| {
                        tabs.open_file(canvas::tool_for_file(&path), path);
                    });
                }
                DiffViewerEvent::Attach(path) => this.attach_to_message(path.clone(), window, cx),
            },
        );
        self.canvas
            .diff_viewers
            .insert(id.to_string(), TabView::new(viewer.clone(), events));
        viewer
    }

    /// Attaches the file at `path` to the message being written.
    pub(in crate::workspace) fn attach_to_message(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composing = self
            .canvas_session()
            .is_some_and(|s| !s.read(cx).read_only());
        if composing {
            self.add_attachment_paths(vec![path], window, cx);
        } else {
            window.push_notification("Open a session to attach files", cx);
        }
    }

    pub(super) fn file_explorer(
        &mut self,
        id: &str,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<FileExplorer> {
        if let Some(tab) = self.canvas.file_explorers.get(id) {
            return tab.view.clone();
        }
        let view = cx.new(|cx| FileExplorer::new(dir, cx));
        let events = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &FileExplorerEvent, window, cx| match event {
                FileExplorerEvent::Open(path) => {
                    let path = path.clone();
                    this.update_canvas_tabs(cx, |tabs| {
                        tabs.open_file(canvas::tool_for_file(&path), path);
                    });
                }
                FileExplorerEvent::Attach(path) => this.attach_to_message(path.clone(), window, cx),
                FileExplorerEvent::Renamed { from, to } => this.follow_rename(from, to, cx),
            },
        );
        self.canvas
            .file_explorers
            .insert(id.to_string(), TabView::new(view.clone(), events));
        view
    }

    /// The board on screen, if one is.
    pub(super) fn canvas_board(&self) -> Option<&String> {
        self.settings
            .ui
            .active_board
            .as_ref()
            .filter(|id| self.project(id).is_some())
    }

    /// Points tabs showing `from`, or a file inside it, at its new
    /// path `to`.
    pub(super) fn follow_rename(&mut self, from: &Path, to: &Path, cx: &mut Context<Self>) {
        let mut moved = Vec::new();
        for tab in self
            .settings
            .ui
            .canvas_tabs
            .values_mut()
            .flat_map(|tabs| tabs.tabs.iter_mut())
            .filter(|tab| {
                matches!(
                    tab.tool,
                    CanvasTool::Markdown | CanvasTool::Editor | CanvasTool::Office
                )
            })
        {
            let Some(rest) = tab.path.as_deref().and_then(|p| p.strip_prefix(from).ok()) else {
                continue;
            };
            tab.path = Some(if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            });
            moved.push(tab.id.clone());
        }
        if moved.is_empty() {
            return;
        }
        // Their viewers reload from the new path; unsaved edits stay with
        // an editor until it is closed.
        self.canvas
            .markdown_viewers
            .retain(|id, viewer| !moved.contains(id) || viewer.read(cx).is_dirty(cx));
        self.canvas
            .office_viewers
            .retain(|id, _| !moved.contains(id));
        self.canvas
            .file_editors
            .retain(|id, editor| !moved.contains(id) || editor.read(cx).is_dirty(cx));
        self.save_settings();
        cx.notify();
    }

    /// The view of browser tab `id` in `scope`, opening its page when it
    /// has none yet.
    pub(super) fn browser_view(
        &mut self,
        id: &str,
        scope: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<BrowserView> {
        if let Some(tab) = self.canvas.browsers.get(id) {
            return tab.view.clone();
        }
        let tab = self
            .settings
            .ui
            .canvas_tabs
            .get(scope)
            .and_then(|tabs| tabs.tabs.iter().find(|t| t.id == id))
            .cloned();
        let owner = tab.as_ref().and_then(|t| t.owner.clone());
        let owner_label = owner.as_ref().map(|owner| {
            self.session_by_id(owner, cx)
                .map(|s| SharedString::from(s.read(cx).record.title.clone()))
                .unwrap_or_else(|| "an agent".into())
        });
        let open = match self.canvas.browser_targets.remove(id) {
            Some((_, page)) => Open::Page(page),
            None => Open::Url(
                tab.and_then(|t| t.url)
                    .unwrap_or_else(|| "about:blank".into()),
            ),
        };
        let scope = scope.to_string();
        let view =
            cx.new(|cx| BrowserView::new(scope.clone(), owner, owner_label, open, window, cx));
        let tab_id = id.to_string();
        let events = cx.subscribe(&view, move |this, view, event: &BrowserViewEvent, cx| {
            let BrowserViewEvent::Changed = event;
            let url = view.read(cx).url().to_string();
            if let Some(tab) = this
                .settings
                .ui
                .canvas_tabs
                .get_mut(&scope)
                .and_then(|tabs| tabs.tabs.iter_mut().find(|t| t.id == tab_id))
                && !url.is_empty()
                && tab.url.as_deref() != Some(url.as_str())
            {
                tab.url = Some(url);
                this.save_settings();
            }
            cx.notify();
        });
        self.canvas
            .browsers
            .insert(id.to_string(), TabView::new(view.clone(), events));
        view
    }

    /// The tab showing `page`, drawn or not.
    pub(super) fn tab_of_page(&self, page: EntityId, cx: &App) -> Option<String> {
        self.canvas
            .browsers
            .iter()
            .find(|(_, tab)| tab.view.read(cx).page().entity_id() == page)
            .map(|(id, _)| id.clone())
            .or_else(|| {
                self.canvas
                    .browser_targets
                    .iter()
                    .find(|(_, (_, p))| p.entity_id() == page)
                    .map(|(id, _)| id.clone())
            })
    }

    /// Adds a tab for a page that appeared without one, or closes the tab of
    /// a page that closed.
    pub(in crate::workspace) fn browser_hub_event(
        &mut self,
        event: &HubEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            HubEvent::Opened {
                scope,
                page,
                url,
                owner,
            } => {
                self.add_browser_tab(scope.clone(), page.clone(), url.clone(), owner.clone(), cx);
            }
            HubEvent::Closed { page } => {
                if let Some(id) = self.tab_of_page(*page, cx) {
                    self.drop_canvas_tab(&id, cx);
                }
            }
            HubEvent::Downloaded { name } => {
                window.push_notification(format!("Downloaded {name} to your Downloads folder"), cx);
            }
            HubEvent::AgentOpen(request) => {
                if let Some(request) = request.borrow_mut().take() {
                    self.agent_open_page(request, cx);
                }
            }
        }
    }

    /// Shows the open `page` in a new tab of `scope`, and the canvas when
    /// that scope is on screen.
    pub(in crate::workspace) fn add_browser_tab(
        &mut self,
        scope: String,
        page: Entity<gpui_web::WebView>,
        url: String,
        owner: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default()
            .add_browser(url, owner, true);
        self.canvas
            .browser_targets
            .insert(id, (scope.clone(), page));
        if self.canvas_scope(cx) == scope {
            self.settings.ui.canvas_open = true;
        }
        self.save_settings();
        cx.notify();
    }

    /// Opens a page in `scope` for `owner` (an agent session, or the user).
    pub(in crate::workspace) fn open_page(
        &mut self,
        scope: &str,
        url: &str,
        owner: Owner,
        cx: &mut Context<Self>,
    ) -> Entity<gpui_web::WebView> {
        crate::canvas::browser::hub::hub(cx).update(cx, |hub, cx| hub.open(scope, url, owner, cx))
    }

    /// Forgets the canvas tabs of a removed project or session,
    /// and its browser with its profile.
    pub(in crate::workspace) fn forget_canvas_tabs(&mut self, scope: &str, cx: &mut App) {
        if self.settings.ui.canvas_tabs.remove(scope).is_some() {
            self.drop_closed_viewers(cx);
            self.save_settings();
        }
        self.canvas.closed_tabs.remove(scope);
        crate::canvas::browser::hub::hub(cx).update(cx, |hub, cx| hub.forget(scope, cx));
    }

    /// Shows `path`, a Markdown or Office document, in a tab of `scope`,
    /// reusing one already showing it, and opens the canvas when that scope is on screen. Returns whether
    /// the file is now visible.
    pub(in crate::workspace) fn open_markdown(
        &mut self,
        scope: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> bool {
        self.settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default()
            .open_file(canvas::tool_for_file(&path), path);
        let visible = self.show_in_scope(&scope, cx);
        self.save_settings();
        cx.notify();
        visible
    }

    /// Opens the canvas when it shows `scope`; whether it does.
    pub(super) fn show_in_scope(&mut self, scope: &str, cx: &App) -> bool {
        let shown = self.canvas_scope(cx) == scope;
        if shown {
            self.settings.ui.canvas_open = true;
        }
        shown
    }

    /// Adds a To-dos tab to the session's scope, without switching to it,
    /// when its agent writes its first task list. `before` is the summary the
    /// workspace last saw; a session it sees for the first time (restored at
    /// start) never adds one, so a closed tab stays closed.
    pub(in crate::workspace) fn show_first_todos(
        &mut self,
        before: Option<&SessionSummary>,
        session: &Entity<Session>,
        cx: &App,
    ) {
        let Some(before) = before else { return };
        let Some(now) = self.session_summaries.get(&session.entity_id()) else {
            return;
        };
        if before.has_todos() || !now.has_todos() {
            return;
        }
        let scope = session_canvas_scope(&session.read(cx).record);
        if self
            .settings
            .ui
            .canvas_tabs
            .entry(scope)
            .or_default()
            .ensure(CanvasTool::Todos)
        {
            self.save_settings();
        }
    }

    /// Shows the claude.ai page an agent published (an `Artifact` call) in
    /// the session's canvas. A tab already showing that artifact is reused:
    /// `reload` fetches its new version, `focus` activates it. Otherwise a
    /// new tab opens and is activated.
    pub(in crate::workspace) fn show_artifact(
        &mut self,
        session: &Entity<Session>,
        url: &str,
        reload: bool,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = crate::chat::artifact::artifact_id(url) else {
            return;
        };
        let (scope, owner) = {
            let record = &session.read(cx).record;
            (session_canvas_scope(record), record.id.clone())
        };
        let existing = self.settings.ui.canvas_tabs.get(&scope).and_then(|tabs| {
            tabs.tabs
                .iter()
                .find(|t| {
                    t.tool == CanvasTool::Browser
                        && t.url
                            .as_deref()
                            .and_then(crate::chat::artifact::artifact_id)
                            == Some(id)
                })
                .map(|t| t.id.clone())
        });
        let Some(tab) = existing else {
            let page = self.open_page(&scope, url, Owner::Session(owner.clone()), cx);
            self.add_browser_tab(scope, page, url.to_string(), Some(owner), cx);
            return;
        };
        if reload {
            self.reload_browser_tab(&tab, cx);
        }
        if focus {
            if let Some(tabs) = self.settings.ui.canvas_tabs.get_mut(&scope) {
                tabs.select(&tab);
            }
            self.show_in_scope(&scope, cx);
            self.save_settings();
        }
        cx.notify();
    }

    /// The editor of Editor tab `id`, showing `path`, made on first use.
    pub(super) fn file_editor(
        &mut self,
        id: &str,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<FileEditor> {
        if let Some(editor) = self.canvas.file_editors.get(id) {
            return editor.clone();
        }
        let editor = cx.new(|cx| FileEditor::new(path.to_path_buf(), window, cx));
        self.watch_close_requests(id, &editor, window, cx);
        self.canvas
            .file_editors
            .insert(id.to_string(), editor.clone());
        editor
    }

    /// Findings tab `id`'s panel, showing `session`'s findings.
    pub(super) fn findings_panel(
        &mut self,
        id: &str,
        session: &Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = match self.canvas.findings_panels.get(id) {
            Some(tab) => tab.view.clone(),
            None => {
                let panel = cx.new(|_| FindingsPanel::new());
                let events = cx.subscribe_in(
                    &panel,
                    window,
                    |this, _, event: &FindingsPanelEvent, window, cx| match event {
                        FindingsPanelEvent::Open { path, line } => {
                            this.open_file_at(path, *line, window, cx)
                        }
                    },
                );
                self.canvas
                    .findings_panels
                    .insert(id.to_string(), TabView::new(panel.clone(), events));
                panel
            }
        };
        let item = self
            .canvas
            .findings_items
            .get(session.read(cx).id())
            .copied();
        panel.update(cx, |panel, cx| panel.show(session, item, cx));
        panel.into_any_element()
    }

    /// The Subagents tab `id`'s view of `session`'s subagents.
    pub(super) fn subagents_panel(
        &mut self,
        id: &str,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let panel = self
            .canvas
            .subagent_panels
            .entry(id.to_string())
            .or_insert_with(|| cx.new(|_| crate::canvas::subagents_panel::SubagentsPanel::new()))
            .clone();
        // A request from Inspect or All in canvas applies once; after it,
        // what the user picks in the tab stays.
        let request = self.canvas.subagent_selection.remove(session.read(cx).id());
        panel.update(cx, |panel, cx| panel.show(session, request, cx));
        panel.into_any_element()
    }

    /// Shows `session`'s subagents in the Subagents tab of its scope, with
    /// the one launched by call `launch_id` selected when given.
    pub(in crate::workspace) fn show_subagent(
        &mut self,
        session: &Entity<Session>,
        launch_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let (scope, id) = {
            let record = &session.read(cx).record;
            (session_canvas_scope(record), record.id.clone())
        };
        self.canvas.subagent_selection.insert(id, launch_id);
        self.settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default()
            .show(CanvasTool::Subagents);
        self.show_in_scope(&scope, cx);
        self.save_settings();
        cx.notify();
    }

    /// Shows `session`'s code review findings in a Findings tab of its
    /// scope: those of item `item`, else its latest.
    pub(in crate::workspace) fn show_findings(
        &mut self,
        session: &Entity<Session>,
        item: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let (scope, id) = {
            let record = &session.read(cx).record;
            (session_canvas_scope(record), record.id.clone())
        };
        match item {
            Some(item) => self.canvas.findings_items.insert(id, item),
            None => self.canvas.findings_items.remove(&id),
        };
        let tabs = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope.clone())
            .or_default();
        match tabs.tabs.iter().find(|t| t.tool == CanvasTool::Findings) {
            Some(tab) => {
                let tab = tab.id.clone();
                tabs.select(&tab);
            }
            None => {
                tabs.add(CanvasTool::Findings);
            }
        }
        self.show_in_scope(&scope, cx);
        self.save_settings();
        cx.notify();
    }

    /// Shows the changes of the file at `path` in the Diff tab, or the file
    /// when it has none.
    pub(in crate::workspace) fn open_change(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cwd) = self.canvas_cwd(cx) else {
            return;
        };
        let scope = self.canvas_scope(cx);
        let tabs = self.settings.ui.canvas_tabs.entry(scope).or_default();
        let here = |tab: &&canvas::CanvasTab| {
            tab.tool == CanvasTool::Diff && tab.path.as_ref().is_none_or(|path| *path == cwd)
        };
        let id = match tabs.tabs.iter().find(here) {
            Some(tab) => tab.id.clone(),
            None => tabs.add_at(CanvasTool::Diff, cwd.clone()),
        };
        tabs.select(&id);
        self.settings.ui.canvas_open = true;
        self.diff_viewer(&id, cwd, window, cx)
            .update(cx, |viewer, cx| viewer.reveal(path, cx));
        self.save_settings();
        cx.notify();
    }

    /// Opens a finding's file, relative to the open session's folder, in
    /// the canvas, at 1-based `line` when it opens in the editor.
    pub(in crate::workspace) fn open_file_at(
        &mut self,
        path: impl AsRef<std::path::Path>,
        line: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cwd) = self.canvas_cwd(cx) else {
            return;
        };
        let scope = self.canvas_scope(cx);
        let path = cwd.join(path);
        let tool = canvas::tool_for_file(&path);
        let id = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope)
            .or_default()
            .open_file(tool, path.clone());
        self.settings.ui.canvas_open = true;
        self.save_settings();
        if tool == CanvasTool::Editor
            && let Some(line) = line
        {
            let editor = self.file_editor(&id, &path, window, cx);
            editor.update(cx, |editor, cx| editor.go_to_line(line, window, cx));
        }
        cx.notify();
    }

    /// Drops the viewers and shells of tabs no longer open in any scope.
    pub(super) fn drop_closed_viewers(&mut self, cx: &mut App) {
        let tabs = &self.settings.ui.canvas_tabs;
        let open = |id: &String| {
            tabs.values()
                .any(|t| t.tabs.iter().any(|tab| &tab.id == id))
        };
        // Closing a tab closes its page.
        let closing = self.canvas.retain_open(open, cx);
        if !closing.is_empty() {
            crate::canvas::browser::hub::hub(cx).update(cx, |hub, cx| {
                for page in &closing {
                    hub.close(page, cx);
                }
            });
        }
    }
}
