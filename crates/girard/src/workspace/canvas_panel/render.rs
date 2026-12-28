//! Drawing the canvas: its tab strip, menus and the active tab.

use super::*;

impl Workspace {
    /// What the active tab shows. Tools are cached views: the workspace
    /// redraws far more often than they change.
    pub(super) fn canvas_body(
        &mut self,
        tab: &CanvasTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match (&tab.tool, &tab.path) {
            (CanvasTool::Markdown, Some(path)) => {
                let viewer = match self.canvas.markdown_viewers.get(&tab.id) {
                    Some(viewer) => viewer.clone(),
                    None => {
                        let viewer = cx.new(|cx| MarkdownViewer::new(path.clone(), cx));
                        self.watch_close_requests(&tab.id, &viewer, window, cx);
                        self.canvas
                            .markdown_viewers
                            .insert(tab.id.clone(), viewer.clone());
                        viewer
                    }
                };
                viewer.cached(tool_style()).into_any_element()
            }
            (CanvasTool::Office, Some(path)) => self
                .canvas
                .office_viewers
                .entry(tab.id.clone())
                .or_insert_with(|| cx.new(|cx| OfficeViewer::new(path.clone(), window, cx)))
                .clone()
                .cached(tool_style())
                .into_any_element(),
            (CanvasTool::Editor, Some(path)) => self
                .file_editor(&tab.id, path, window, cx)
                .cached(tool_style())
                .into_any_element(),
            // Diff tabs saved before they had a checkout show the current one.
            (CanvasTool::Diff, path) => match path.clone().or_else(|| self.canvas_cwd(cx)) {
                Some(dir) => self
                    .diff_viewer(&tab.id, dir, window, cx)
                    .cached(tool_style())
                    .into_any_element(),
                None => canvas::placeholder(CanvasTool::Diff, cx),
            },
            (CanvasTool::Files, path) => match path.clone().or_else(|| self.canvas_cwd(cx)) {
                Some(dir) => self
                    .file_explorer(&tab.id, dir, window, cx)
                    .cached(tool_style())
                    .into_any_element(),
                None => canvas::placeholder(CanvasTool::Files, cx),
            },
            (CanvasTool::Todos, _) => match self.canvas_session() {
                Some(session) => {
                    let s = session.read(cx);
                    canvas::todo_panel::render(s.todos.as_deref(), s.is_busy(), &s.record.title, cx)
                }
                None => canvas::placeholder(CanvasTool::Todos, cx),
            },
            (CanvasTool::Subagents, _) => match self.canvas_session().cloned() {
                Some(session) => self.subagents_panel(&tab.id, &session, cx),
                None => canvas::placeholder(CanvasTool::Subagents, cx),
            },
            (CanvasTool::Findings, _) => match self.canvas_session().cloned() {
                Some(session) => self.findings_panel(&tab.id, &session, window, cx),
                None => canvas::placeholder(CanvasTool::Findings, cx),
            },
            (CanvasTool::Terminal, cwd) => self
                .terminal_view(&tab.id, cwd.as_deref(), cx)
                .cached(tool_style())
                .into_any_element(),
            (CanvasTool::Processes, _) => self
                .processes_view(&tab.id, &self.canvas_scope(cx), cx)
                .cached(tool_style())
                .into_any_element(),
            // Not cached: the page under the window follows the view's
            // bounds, which it reports as it paints.
            (CanvasTool::Browser, _) => self
                .browser_view(&tab.id, &self.canvas_scope(cx), window, cx)
                .into_any_element(),
            (tool, _) => canvas::placeholder(*tool, cx),
        }
    }

    /// The draggable leading edge; a double-click restores the default width.
    pub(super) fn canvas_resize_handle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        resize_band::resize_band(
            "canvas-resize",
            px(0.),
            CanvasResize,
            "Drag to resize\nDouble-click to reset",
            self.canvas_hide_pending(),
            move |cx| {
                workspace
                    .update(cx, |this, cx| this.reset_canvas_width(cx))
                    .ok();
            },
        )
    }

    pub(in crate::workspace) fn canvas_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        canvas_toggle_button(self.settings.ui.canvas_open)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_canvas(cx)))
    }

    pub(super) fn add_tab_button(&self, scope: &str, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.entity().downgrade();
        let tools = canvas_tools(scope);
        crate::design::compact_button("canvas-add-tab")
            .icon(Lucide::Plus)
            .small()
            .ghost()
            .accessibility_label("Add tab")
            .tooltip("Add tab")
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                fill_menu(menu, add_menu_rows(tools), |row| match row {
                    MenuRow::Add(tool) => {
                        let workspace = workspace.clone();
                        PopupMenuItem::new(tool.label()).icon(tool.icon()).on_click(
                            move |_, window, cx| {
                                workspace
                                    .update(cx, |this, cx| this.add_canvas_tab(tool, window, cx))
                                    .ok();
                            },
                        )
                    }
                    _ => reopen_item(&workspace, cx),
                })
            })
    }

    /// The menu a right-click on tab `id` opens, made from the tabs as they
    /// are when it opens.
    pub(super) fn canvas_tab_menu(
        &self,
        id: &str,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let workspace = cx.entity().downgrade();
        let id = id.to_string();
        move |menu, _, cx| {
            let Some(entity) = workspace.upgrade() else {
                return menu;
            };
            let this = entity.read(cx);
            let Some(tabs) = this.settings.ui.canvas_tabs.get(&this.canvas_scope(cx)) else {
                return menu;
            };
            let Some(ix) = tabs.tabs.iter().position(|tab| tab.id == id) else {
                return menu;
            };
            let tab = &tabs.tabs[ix];
            let action = |f: fn(&mut Workspace, &str, &mut Window, &mut Context<Workspace>)| {
                let (workspace, id) = (workspace.clone(), id.clone());
                // Once the menu has put focus back where it was, so a tab
                // that closes hands it on.
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let (workspace, id) = (workspace.clone(), id.clone());
                    window.defer(cx, move |window, cx| {
                        workspace
                            .update(cx, |this, cx| f(this, &id, window, cx))
                            .ok();
                    });
                }
            };
            let copy = copy_text(tab);
            fill_menu(menu, tab_menu_rows(tab), |row| match row {
                MenuRow::Close => PopupMenuItem::new("Close")
                    .icon(Icon::new(Lucide::X))
                    .on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tab(id, window, cx)
                    })),
                MenuRow::CloseOthers => PopupMenuItem::new("Close others")
                    .disabled(tabs.tabs.len() < 2)
                    .on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tabs(id, Closing::Others, window, cx)
                    })),
                MenuRow::CloseRight => PopupMenuItem::new("Close tabs to the right")
                    .disabled(ix + 1 == tabs.tabs.len())
                    .on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tabs(id, Closing::Right, window, cx)
                    })),
                MenuRow::CloseAll => {
                    PopupMenuItem::new("Close all").on_click(action(|this, id, window, cx| {
                        this.request_close_canvas_tabs(id, Closing::All, window, cx)
                    }))
                }
                MenuRow::Duplicate => PopupMenuItem::new("Duplicate")
                    .icon(Icon::new(Lucide::CopyPlus))
                    .disabled(!tab.tool.duplicable())
                    .on_click(action(|this, id, window, cx| {
                        this.duplicate_canvas_tab(id, window, cx)
                    })),
                MenuRow::Reload => PopupMenuItem::new("Reload")
                    .icon(Icon::new(Lucide::RotateCw))
                    .on_click(action(|this, id, _, cx| this.reload_browser_tab(id, cx))),
                MenuRow::Copy => {
                    let (label, text) = copy.clone().unwrap_or_default();
                    PopupMenuItem::new(label)
                        .icon(Icon::new(Lucide::Copy))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                        })
                }
                _ => reopen_item(&workspace, cx),
            })
        }
    }

    /// A canvas tab's label: its icon and title, and marks for a ticket's
    /// worktree, a container and unsaved changes, with its path or page in
    /// the tooltip.
    pub(super) fn canvas_tab_label(&self, tab: &CanvasTab, theme: &Theme, cx: &App) -> AnyElement {
        let id = &tab.id;
        let title = match tab.tool {
            CanvasTool::Terminal => Some(
                self.canvas
                    .terminals
                    .get(&tab.id)
                    .and_then(|t| t.view.read(cx).title().map(SharedString::from))
                    .unwrap_or_else(|| tab.tool.label().into()),
            ),
            CanvasTool::Browser => self
                .canvas
                .browsers
                .get(&tab.id)
                .and_then(|t| t.view.read(cx).title(cx).map(SharedString::from)),
            _ => None,
        };
        let dirty = self.canvas_tab_dirty(&tab.id, cx);
        let contained = tab.tool == CanvasTool::Terminal && tab.owner.is_some();
        let ticket = self.tab_ticket(tab).map(|ticket| ticket.title.clone());
        let label = h_flex()
            .gap_1p5()
            .child(tab.tool.icon().small())
            .child(
                div()
                    .max_w(px(160.))
                    .truncate()
                    .child(title.unwrap_or_else(|| tab.label())),
            )
            .when(ticket.is_some(), |label| {
                label.child(
                    div()
                        .id(SharedString::from(format!("canvas-tab-worktree-{id}")))
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::GitBranch).xsmall())
                        .test_support(),
                )
            })
            .when(contained, |label| {
                label.child(
                    div()
                        .id(SharedString::from(format!("canvas-tab-container-{id}")))
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::Container).xsmall())
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(
                                "Runs in the session's container",
                            )
                            .build(window, cx)
                        }),
                )
            })
            .when(dirty, |label| {
                label.child(
                    div()
                        .id(SharedString::from(format!("canvas-tab-unsaved-{id}")))
                        .size(px(6.))
                        .rounded_full()
                        .bg(theme.foreground)
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new("Unsaved changes")
                                .build(window, cx)
                        }),
                )
            });
        let tip = tab
            .path
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .or_else(|| tab.url.clone().filter(|url| url != "about:blank"))
            .map(|tip| match &ticket {
                Some(title) => format!("{tip}\nIn the worktree of “{title}”"),
                None => tip,
            });
        match tip {
            Some(path) => {
                let path = SharedString::from(path);
                label
                    .id(SharedString::from(format!("canvas-tab-label-{id}")))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(path.clone()).build(window, cx)
                    })
                    .into_any_element()
            }
            None => label.into_any_element(),
        }
    }

    /// A tab in the canvas's strip: a click shows it, a middle-click or its
    /// × closes it, and its menu has the rest.
    pub(super) fn canvas_tab_chip(
        &self,
        tab: &CanvasTab,
        selected: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let id = tab.id.clone();
        let label = self.canvas_tab_label(tab, theme, cx);
        let menu = self.canvas_tab_menu(&id, cx);
        let group = SharedString::from(format!("canvas-tab-{id}"));
        let close = Button::new(SharedString::from(format!("canvas-close-{id}")))
            .icon(Icon::new(Lucide::X).size(px(12.)))
            .xsmall()
            .ghost()
            .size(px(20.))
            .min_w(px(20.))
            .accessibility_label("Close tab")
            .map(|close| {
                if selected {
                    close.tooltip_with_action(
                        "Close tab",
                        &crate::CloseCanvasTab,
                        Some(canvas::CONTEXT),
                    )
                } else {
                    close.tooltip("Close tab")
                }
            })
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.request_close_canvas_tab(&id, window, cx);
                }
            }));
        h_flex()
            .id(group.clone())
            .group(group.clone())
            .flex_shrink_0()
            .h(px(design::COMPACT_CONTROL))
            .pl_2()
            .pr_1()
            .gap_1()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .map(|d| {
                if selected {
                    d.bg(theme.background).text_color(theme.foreground)
                } else {
                    d.text_color(theme.muted_foreground)
                        .hover(|d| d.bg(theme.sidebar_accent.opacity(0.5)))
                }
            })
            // A middle-click closes the tab: pressed and released on
            // it, not dragged in from elsewhere.
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener({
                    let id = id.clone();
                    move |this, _, _, _| this.canvas.middle_press = Some(id.clone())
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener({
                    let id = id.clone();
                    move |this, _, window, cx| {
                        if this.canvas.middle_press.take() == Some(id.clone()) {
                            cx.stop_propagation();
                            this.request_close_canvas_tab(&id, window, cx);
                        }
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener({
                    let id = id.clone();
                    move |this, _, _, _| {
                        if this.canvas.middle_press.as_ref() == Some(&id) {
                            this.canvas.middle_press = None;
                        }
                    }
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if !this.canvas_tab_on_screen(&id) {
                    this.keep_canvas_focus(window, cx);
                }
                this.update_canvas_tabs(cx, |tabs| tabs.select(&id));
            }))
            .child(label)
            // Only the shown tab keeps its × in sight; the rest show
            // theirs on hover.
            .child(
                div()
                    .when(!selected, |d| {
                        d.opacity(0.).group_hover(group, |d| d.opacity(1.))
                    })
                    .child(close),
            )
            .context_menu(menu)
    }

    pub(in crate::workspace) fn render_canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let policy = if self.panel_drag.is_some() {
            crate::motion::snap()
        } else {
            crate::motion::normal(cx)
        };
        let open = self.settings.ui.canvas_open;
        let t = crate::motion::progress("canvas-open", open, policy, window, cx);
        if open || t <= 0. {
            self.canvas_closing_from = None;
        }
        if !open && t <= 0. {
            return None;
        }
        let scope = self.canvas_scope(cx);
        let theme = cx.theme().clone();
        let tabs = self
            .settings
            .ui
            .canvas_tabs
            .get(&scope)
            .cloned()
            .unwrap_or_default();
        let active = tabs.active_tab().cloned();

        // The canvas's stretch of the header band: whose it is, pill tabs, the
        // add menu, and at the far end the button hiding the canvas.
        let mut strip = h_flex()
            .id("canvas-tabs")
            .flex_shrink(1.)
            .min_w_0()
            .gap_1()
            .overflow_x_scroll()
            .track_scroll(&self.canvas.tabs_scroll);
        // A tab just opened or switched to is in sight.
        if self.canvas.tab_shown.as_ref().map(|(id, _)| id) != active.as_ref().map(|tab| &tab.id)
            && let Some(ix) = tabs
                .tabs
                .iter()
                .position(|tab| Some(&tab.id) == active.as_ref().map(|a| &a.id))
        {
            self.canvas.tabs_scroll.scroll_to_item(ix);
        }
        for tab in &tabs.tabs {
            let selected = active.as_ref().is_some_and(|a| a.id == tab.id);
            strip = strip.child(self.canvas_tab_chip(tab, selected, &theme, cx));
        }
        // In a narrow canvas the place and the tabs give way; the toggle
        // that hides it stays at the end, in view.
        let header = design::header_bar(cx)
            .px_2()
            .gap_1()
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .overflow_hidden()
                    .child(self.canvas_place_chip(&scope, cx)),
            )
            .child(main_header::tool_divider(cx))
            .child(strip)
            .child(div().flex_shrink_0().child(self.add_tab_button(&scope, cx)))
            .child(div().flex_1())
            .child(div().flex_shrink_0().child(self.canvas_toggle(cx)));

        // Switching tabs fades the new one in; tools are cached views, so
        // under a fading overlay rather than faded themselves. The first tab
        // shown is just there.
        let fade = active.as_ref().and_then(|tab| {
            if self.canvas.tab_shown.as_ref().map(|(id, _)| id) != Some(&tab.id) {
                let born = self
                    .canvas
                    .tab_shown
                    .is_some()
                    .then(|| crate::motion::now(cx));
                self.canvas.tab_shown = Some((tab.id.clone(), born));
            }
            let born = self.canvas.tab_shown.as_ref()?.1?;
            crate::motion::surface_fade(born, theme.background, window, cx)
        });
        let body = match active {
            Some(tab) => self.canvas_body(&tab, window, cx),
            None => v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No tabs open"),
                )
                .child(h_flex().flex_wrap().justify_center().gap_2().children(
                    canvas_tools(&scope).iter().copied().map(|tool| {
                        crate::design::button(SharedString::from(format!(
                            "canvas-empty-{}",
                            tool.label()
                        )))
                        .icon(tool.icon())
                        .label(tool.label())
                        .small()
                        .secondary()
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.add_canvas_tab(tool, window, cx),
                        ))
                    }),
                ))
                .into_any_element(),
        };

        // The canvas slides in and out at its own width, clipped, so its
        // tools don't rewrap on the way.
        // Closing slides out at the width it had, fitted to the window as
        // the open canvas is.
        let full = self.canvas_closing_from.map_or_else(
            || self.canvas_width(window),
            |w| self.fit_canvas_width(w, window),
        );
        let canvas = v_flex()
            .relative()
            .w(px(full))
            .h_full()
            .flex_shrink_0()
            // Nothing in it spills over the main pane.
            .overflow_hidden()
            .when(
                self.canvas_hide_pending() || self.canvas_closing_from.is_some(),
                |d| d.opacity(resize_band::PENDING_OPACITY),
            )
            // No background: the window's (HoleBackground) shows here,
            // except where a page shows through.
            .child(header)
            // Focus stays out of the tab strip and the resize handle, so
            // clicking those keeps the cursor in the message box.
            .child(
                v_flex()
                    .key_context(canvas::CONTEXT)
                    .track_focus(&self.canvas.focus)
                    .on_action(cx.listener(|this, _: &crate::CloseCanvasTab, window, cx| {
                        this.close_active_canvas_tab(window, cx)
                    }))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(body)
                    .children(fade),
            )
            .child(self.canvas_resize_handle(cx));
        if t >= 1. {
            return Some(canvas.into_any_element());
        }
        // It takes its width in the row at once as it shows, and keeps it
        // until it has slid away, so the main pane lays out once per slide.
        Some(
            div()
                .w(px(full))
                .h_full()
                .flex_shrink_0()
                .overflow_hidden()
                .child(canvas.left(px(full * (1. - t))))
                .into_any_element(),
        )
    }
}
