//! Opening, closing and reopening canvas tabs.

use super::*;

impl Workspace {
    /// Changes the tabs of the current scope; empty scopes are forgotten.
    pub(super) fn update_canvas_tabs(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CanvasTabs),
    ) {
        let scope = self.canvas_scope(cx);
        self.update_canvas_tabs_in(&scope, cx, f);
    }

    /// Changes the tabs of `scope`; empty scopes are forgotten.
    pub(super) fn update_canvas_tabs_in(
        &mut self,
        scope: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CanvasTabs),
    ) {
        let tabs = self
            .settings
            .ui
            .canvas_tabs
            .entry(scope.to_string())
            .or_default();
        f(tabs);
        if tabs.tabs.is_empty() {
            self.settings.ui.canvas_tabs.remove(scope);
        }
        self.drop_closed_viewers(cx);
        self.save_settings();
        cx.notify();
    }

    /// Opens a tab for `tool` in the current scope. A diff or file explorer
    /// shows [`Self::canvas_cwd`]; a terminal starts there and takes focus.
    pub(in crate::workspace) fn add_canvas_tab(
        &mut self,
        tool: CanvasTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(tool, CanvasTool::Diff | CanvasTool::Files) {
            let cwd = self.canvas_cwd(cx);
            self.update_canvas_tabs(cx, |tabs| {
                match cwd {
                    Some(cwd) => tabs.add_at(tool, cwd),
                    None => tabs.add(tool),
                };
            });
            return;
        }
        if tool == CanvasTool::Browser {
            let scope = self.canvas_scope(cx);
            let mut id = None;
            self.update_canvas_tabs(cx, |tabs| {
                id = Some(tabs.add_browser("about:blank".into(), None, true))
            });
            if let Some(id) = id {
                let view = self.browser_view(&id, &scope, window, cx);
                view.update(cx, |view, cx| view.focus_url(window, cx));
            }
            return;
        }
        if matches!(
            tool,
            CanvasTool::Todos | CanvasTool::Subagents | CanvasTool::Processes
        ) {
            // One task list and one process list per scope: the task list
            // follows the session on screen.
            self.update_canvas_tabs(cx, |tabs| {
                tabs.show(tool);
            });
            return;
        }
        if tool != CanvasTool::Terminal {
            self.update_canvas_tabs(cx, |tabs| {
                tabs.add(tool);
            });
            return;
        }
        let Some(cwd) = self.canvas_cwd(cx).or_else(dirs::home_dir) else {
            return;
        };
        // A session whose agent runs in a container gets its shell there.
        let owner = self
            .canvas_session()
            .filter(|session| self.session_container(session, cx).is_some())
            .map(|session| session.read(cx).record.id.clone());
        let mut id = None;
        self.update_canvas_tabs(cx, |tabs| {
            let tab = tabs.add_terminal(cwd.clone());
            if let Some(t) = tabs.tabs.iter_mut().find(|t| t.id == tab) {
                t.owner = owner;
            }
            id = Some(tab);
        });
        if let Some(id) = id {
            self.focus_terminal(&id, Some(&cwd), window, cx);
        }
    }

    /// Starts the shell of terminal tab `id` in `cwd`, unless it runs
    /// already, and gives it focus.
    pub(super) fn focus_terminal(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.terminal_view(id, cwd, cx);
        window.focus(&view.focus_handle(cx), cx);
    }

    /// Whether `tab` is a terminal of a session whose container is gone; a
    /// new shell for it would start on this computer instead.
    pub(super) fn terminal_container_gone(&self, tab: &CanvasTab, cx: &App) -> bool {
        tab.tool == CanvasTool::Terminal
            && tab.owner.as_ref().is_some_and(|owner| {
                self.session_by_id(owner, cx)
                    .and_then(|session| self.session_container(&session, cx))
                    .is_none()
            })
    }

    /// Whether tab `id` holds unsaved edits.
    pub(in crate::workspace) fn canvas_tab_dirty(&self, id: &str, cx: &App) -> bool {
        self.canvas
            .file_editors
            .get(id)
            .is_some_and(|editor| editor.read(cx).is_dirty(cx))
            || self
                .canvas
                .markdown_viewers
                .get(id)
                .is_some_and(|viewer| viewer.read(cx).is_dirty(cx))
    }

    /// Closes the current tab, asking first when that stops a program, or
    /// hides the canvas when it has none.
    pub(super) fn close_active_canvas_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It still takes keys while it slides away.
        if !self.settings.ui.canvas_open {
            return;
        }
        let Some(id) = self
            .settings
            .ui
            .canvas_tabs
            .get(&self.canvas_scope(cx))
            .and_then(|tabs| Some(tabs.active_tab()?.id.clone()))
        else {
            self.toggle_canvas(cx);
            self.focus_main_pane(window, cx);
            return;
        };
        // Programs in a terminal have uses of their own for the key, so it
        // may well have been meant for them.
        let runs_program = self
            .canvas
            .terminals
            .get(&id)
            .is_some_and(|terminal| terminal.view.read(cx).runs_program());
        if !runs_program {
            self.request_close_canvas_tab(&id, window, cx);
            return;
        }
        let workspace = cx.entity().downgrade();
        crate::confirm::Confirm::new("Close the terminal and stop its program?", "Close")
            .cancel("Keep open")
            .open(window, cx, move |window, cx| {
                // Focus goes back to the terminal before its tab closes.
                window.close_dialog(cx);
                workspace
                    .update(cx, |this, cx| this.close_canvas_tab(&id, window, cx))
                    .ok();
                false
            });
    }

    /// Puts focus in the message box, or nowhere when the main pane shows
    /// something else: the canvas it was in is going.
    pub(super) fn focus_main_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conversation = self.active.is_some()
            && self.remote_view.is_none()
            && self.settings.ui.active_board.is_none()
            && !self.settings.ui.all_boards.open
            && !self.settings.home.open;
        if conversation {
            self.focus_composer(window, cx);
        } else {
            window.blur(cx);
        }
    }

    /// Whether tab `id` is the one on screen.
    pub(super) fn canvas_tab_on_screen(&self, id: &str) -> bool {
        self.canvas
            .tab_shown
            .as_ref()
            .is_some_and(|(shown, _)| shown == id)
    }

    /// Moves focus in the tab on screen, which is about to go, to the canvas,
    /// so it isn't lost with the tab. Focus elsewhere stays.
    pub(super) fn keep_canvas_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.canvas.focus.contains_focused(window, cx) {
            window.focus(&self.canvas.focus, cx);
        }
    }

    /// Closes tab `id`, after asking about unsaved edits when it has some.
    pub(super) fn request_close_canvas_tab(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = self.canvas.file_editors.get(id).cloned() {
            self.update_canvas_tabs(cx, |tabs| tabs.select(id));
            editor.update(cx, |editor, cx| editor.request_close(cx));
        } else if let Some(viewer) = self.canvas.markdown_viewers.get(id).cloned() {
            self.update_canvas_tabs(cx, |tabs| tabs.select(id));
            viewer.update(cx, |viewer, cx| viewer.request_close(cx));
        } else {
            self.close_canvas_tab(id, window, cx);
        }
    }

    /// Closes tab `id` when its view says it may close.
    pub(super) fn watch_close_requests<V: EventEmitter<FileEditorEvent>>(
        &mut self,
        id: &str,
        view: &Entity<V>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let tab = id.to_string();
        let events = cx.subscribe_in(
            view,
            window,
            move |this, _, event: &FileEditorEvent, window, cx| {
                let FileEditorEvent::Close = event;
                this.close_canvas_tab(&tab, window, cx);
            },
        );
        self.canvas.file_events.insert(id.to_string(), events);
    }

    /// Closes tab `id` for the user, in whichever scope has it, and offers
    /// it for reopening.
    pub(super) fn close_canvas_tab(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas_tab_on_screen(id) {
            self.keep_canvas_focus(window, cx);
        }
        if let Some((scope, closed)) = self.remove_canvas_tab(id, cx) {
            self.remember_closed_tabs(&scope, [closed]);
        }
    }

    /// Removes tab `id`, whose shell or page ended by itself, from whichever
    /// scope has it. The user didn't close it, so it isn't offered for
    /// reopening.
    pub(super) fn drop_canvas_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        self.remove_canvas_tab(id, cx);
    }

    /// Removes tab `id` from whichever scope has it, shown or not.
    pub(super) fn remove_canvas_tab(
        &mut self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> Option<(String, ClosedTab)> {
        let scope = self
            .settings
            .ui
            .canvas_tabs
            .iter()
            .find(|(_, tabs)| tabs.tabs.iter().any(|tab| tab.id == id))
            .map(|(scope, _)| scope.clone())?;
        let mut closed = None;
        self.update_canvas_tabs_in(&scope, cx, |tabs| closed = tabs.close(id));
        Some((scope, closed?))
    }

    /// Offers tabs the user closed in `scope` for reopening, the last one
    /// first.
    pub(super) fn remember_closed_tabs(
        &mut self,
        scope: &str,
        closed: impl IntoIterator<Item = ClosedTab>,
    ) {
        let remembered = self
            .canvas
            .closed_tabs
            .entry(scope.to_string())
            .or_default();
        for tab in closed {
            remembered.push(tab);
        }
    }

    /// Closes the tabs a bulk close asked on tab `anchor` takes, after asking
    /// once about those with unsaved edits.
    pub(super) fn request_close_canvas_tabs(
        &mut self,
        anchor: &str,
        which: Closing,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = self.canvas_scope(cx);
        let Some(tabs) = self.settings.ui.canvas_tabs.get(&scope) else {
            return;
        };
        let ids = tabs.closing(anchor, which);
        let unsaved: Vec<_> = tabs
            .tabs
            .iter()
            .filter(|tab| ids.contains(&tab.id) && self.canvas_tab_dirty(&tab.id, cx))
            .map(|tab| tab.label())
            .collect();
        if unsaved.is_empty() {
            self.close_canvas_tabs(&scope, &ids, anchor, window, cx);
            return;
        }
        let workspace = cx.entity().downgrade();
        let anchor = anchor.to_string();
        unsaved
            .into_iter()
            .fold(
                crate::confirm::Confirm::new("Discard unsaved changes?", "Discard")
                    .cancel("Keep editing"),
                |confirm, label| confirm.item(Lucide::FileText, label.to_string()),
            )
            .open(window, cx, move |window, cx| {
                // Focus goes back where it was before its tab closes.
                window.close_dialog(cx);
                workspace
                    .update(cx, |this, cx| {
                        this.close_canvas_tabs(&scope, &ids, &anchor, window, cx)
                    })
                    .ok();
                false
            });
    }

    /// Closes tabs `ids` of `scope` for the user, unsaved edits and all, and
    /// offers them for reopening; when the active one goes, `anchor` takes
    /// over.
    pub(super) fn close_canvas_tabs(
        &mut self,
        scope: &str,
        ids: &[String],
        anchor: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ids.iter().any(|id| self.canvas_tab_on_screen(id)) {
            self.keep_canvas_focus(window, cx);
        }
        let mut closed = Vec::new();
        self.update_canvas_tabs_in(scope, cx, |tabs| closed = tabs.close_tabs(ids, anchor));
        self.remember_closed_tabs(scope, closed);
    }

    /// Opens a copy of tab `id` beside it; a copied terminal takes focus. A
    /// terminal whose session's container is gone isn't copied.
    pub(super) fn duplicate_canvas_tab(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let original = self
            .settings
            .ui
            .canvas_tabs
            .get(&self.canvas_scope(cx))
            .and_then(|tabs| tabs.tabs.iter().find(|tab| tab.id == id));
        if original.is_some_and(|tab| self.terminal_container_gone(tab, cx)) {
            window.push_notification(CONTAINER_GONE, cx);
            return;
        }
        let mut copy = None;
        self.update_canvas_tabs(cx, |tabs| {
            copy = tabs
                .duplicate(id)
                .and_then(|copy| tabs.tabs.iter().find(|tab| tab.id == copy).cloned());
        });
        if let Some(copy) = copy.filter(|copy| copy.tool == CanvasTool::Terminal) {
            self.focus_terminal(&copy.id, copy.path.as_deref(), window, cx);
        }
    }

    /// Whether the current scope has a closed tab to reopen.
    pub(super) fn can_reopen_canvas_tab(&self, cx: &App) -> bool {
        self.canvas
            .closed_tabs
            .get(&self.canvas_scope(cx))
            .is_some_and(|closed| !closed.is_empty())
    }

    /// Reopens the tab the current scope closed last, where it stood (see
    /// [`CanvasTabs::restore`]). A terminal gets a new shell that takes
    /// focus, unless its session's container is gone.
    pub(in crate::workspace) fn reopen_canvas_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = self.canvas_scope(cx);
        let Some(closed) = self
            .canvas
            .closed_tabs
            .get_mut(&scope)
            .and_then(ClosedTabs::pop)
        else {
            return;
        };
        if self.terminal_container_gone(&closed.tab, cx) {
            window.push_notification(CONTAINER_GONE, cx);
            return;
        }
        let (tool, cwd) = (closed.tab.tool, closed.tab.path.clone());
        let mut reopened = None;
        self.update_canvas_tabs_in(&scope, cx, |tabs| reopened = Some(tabs.restore(closed)));
        if tool == CanvasTool::Terminal
            && let Some(id) = reopened
        {
            self.focus_terminal(&id, cwd.as_deref(), window, cx);
        }
    }

    /// Reloads the page of browser tab `id`, drawn or not.
    pub(super) fn reload_browser_tab(&self, id: &str, cx: &mut App) {
        if let Some(browser) = self.canvas.browsers.get(id) {
            browser.view.update(cx, |view, cx| view.reload(cx));
        } else if let Some((_, page)) = self.canvas.browser_targets.get(id) {
            page.read(cx).reload();
        }
    }
}
