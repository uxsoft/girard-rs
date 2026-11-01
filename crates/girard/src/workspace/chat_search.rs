//! The search box floating over the transcript (Cmd/Ctrl+F).

use gpui_kit::component::Selectable as _;

use super::*;

/// Routes the find actions to `workspace`, open in `window`.
pub(crate) fn register_find_actions(
    window: AnyWindowHandle,
    workspace: WeakEntity<Workspace>,
    cx: &mut App,
) {
    let find = {
        let workspace = workspace.clone();
        // Actions reach app listeners while their window is still being
        // updated, so it is updated again once dispatch is over.
        move |cx: &mut App| {
            let workspace = workspace.clone();
            cx.defer(move |cx| {
                window
                    .update(cx, |_, window, cx| {
                        workspace
                            .update(cx, |w, cx| w.open_chat_search(window, cx))
                            .ok();
                    })
                    .ok();
            });
        }
    };
    cx.on_action({
        let find = find.clone();
        move |_: &crate::FindInConversation, cx| find(cx)
    });
    // Text fields turn the find key into their own Search action, which
    // reaches here from fields that don't search.
    cx.on_action(move |_: &gpui_kit::component::input::Search, cx| find(cx));
    cx.on_action({
        let workspace = workspace.clone();
        move |_: &crate::FindNext, cx| {
            workspace.update(cx, |w, cx| w.chat_search_step(1, cx)).ok();
        }
    });
    cx.on_action(move |_: &crate::FindPrevious, cx| {
        workspace
            .update(cx, |w, cx| w.chat_search_step(-1, cx))
            .ok();
    });
}

/// The open search box; the session it searches holds the matches.
pub(super) struct ChatSearch {
    pub(super) input: Entity<InputState>,
    case_sensitive: bool,
    /// Searches once typing pauses.
    pending: Option<Task<()>>,
    _subscription: Subscription,
}

/// How long typing must pause before the conversation is searched.
const SEARCH_DELAY: std::time::Duration = std::time::Duration::from_millis(150);

impl Workspace {
    /// Opens the search box over the conversation, or selects its query.
    pub(crate) fn open_chat_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_none() || self.settings.active_board.is_some() {
            return;
        }
        let input = match &self.chat_search {
            Some(search) => search.input.clone(),
            None => {
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Find in conversation"));
                let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                    if let InputEvent::Change = event {
                        this.schedule_chat_search(cx)
                    }
                });
                self.chat_search = Some(ChatSearch {
                    input: input.clone(),
                    case_sensitive: false,
                    pending: None,
                    _subscription: subscription,
                });
                // The transcript makes room for the box while it's open.
                self.run_chat_search(cx);
                cx.notify();
                input
            }
        };
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// Closes the search box, clearing its highlights, and returns to the composer.
    pub(super) fn close_chat_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_chat_search(cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
    }

    /// Closes the search box without moving focus, e.g. as the conversation goes.
    pub(super) fn end_chat_search(&mut self, cx: &mut Context<Self>) {
        if self.chat_search.take().is_none() {
            return;
        }
        if let Some(session) = &self.active {
            session.update(cx, |s, cx| s.close_search(cx));
        }
        cx.notify();
    }

    /// Searches once typing pauses for [`SEARCH_DELAY`].
    fn schedule_chat_search(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &mut self.chat_search else {
            return;
        };
        search.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            this.update(cx, |this, cx| this.run_chat_search(cx)).ok();
        }));
    }

    /// Runs a search still waiting for typing to pause, before moving
    /// between its matches.
    fn flush_chat_search(&mut self, cx: &mut Context<Self>) {
        if self
            .chat_search
            .as_mut()
            .is_some_and(|search| search.pending.take().is_some())
        {
            self.run_chat_search(cx);
        }
    }

    /// Searches the active conversation for the box's query.
    pub(super) fn run_chat_search(&mut self, cx: &mut Context<Self>) {
        let _span = crate::perf::span("run_chat_search");
        if let Some(search) = &mut self.chat_search {
            search.pending = None;
        }
        let (Some(search), Some(session)) = (&self.chat_search, &self.active) else {
            return;
        };
        let query = search.input.read(cx).value();
        let case_sensitive = search.case_sensitive;
        session.update(cx, |s, cx| s.set_search(&query, case_sensitive, cx));
    }

    /// Moves to the next (1) or previous (-1) match while the box is open.
    pub(crate) fn chat_search_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.chat_search.is_none() {
            return;
        }
        self.flush_chat_search(cx);
        if let Some(session) = &self.active {
            session.update(cx, |s, cx| s.search_step(delta, cx));
        }
    }

    fn toggle_chat_search_case(&mut self, cx: &mut Context<Self>) {
        if let Some(search) = &mut self.chat_search {
            search.case_sensitive = !search.case_sensitive;
        }
        self.run_chat_search(cx);
        cx.notify();
    }

    /// Before the active conversation changes to `next`: carries the search
    /// over to it, or closes the box when no conversation follows.
    pub(super) fn switch_chat_search(
        &mut self,
        next: Option<&Entity<Session>>,
        cx: &mut Context<Self>,
    ) {
        if self.chat_search.is_none() || self.active.as_ref() == next {
            return;
        }
        if let Some(session) = &self.active {
            session.update(cx, |s, cx| s.close_search(cx));
        }
        match next {
            Some(next) => {
                self.active = Some(next.clone());
                self.run_chat_search(cx);
            }
            None => self.chat_search = None,
        }
    }

    /// The header button that opens the search box.
    pub(super) fn chat_search_button(&self, cx: &mut Context<Self>) -> AnyElement {
        crate::design::compact_button("find-in-conversation")
            .icon(Lucide::Search)
            .small()
            .ghost()
            .selected(self.chat_search.is_some())
            .accessibility_label("Find in conversation")
            .tooltip_with_action("Find in conversation", &crate::FindInConversation, None)
            .on_click(cx.listener(|this, _, window, cx| this.open_chat_search(window, cx)))
            .into_any_element()
    }

    /// The open search box, floated over the transcript's top right.
    pub(super) fn render_chat_search(
        &self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let search = self.chat_search.as_ref()?;
        let theme = cx.theme();
        let has_query = !search.input.read(cx).value().is_empty();
        let (current, count) = session.read(cx).search_status().unwrap_or((None, 0));
        let status = match (has_query, current) {
            (false, _) => String::new(),
            (true, Some(current)) => format!("{} of {count}", current + 1),
            (true, None) => "No results".into(),
        };
        Some(
            h_flex()
                .id("chat-search")
                .w(crate::design::layout_px(360.))
                .gap_1()
                .p_1()
                .pl_2()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_md()
                .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                    this.close_chat_search(window, cx);
                    cx.stop_propagation();
                }))
                // Enter and Shift+Enter move between matches.
                .capture_action(cx.listener(|this, action: &Enter, _, cx| {
                    this.chat_search_step(if action.shift { -1 } else { 1 }, cx);
                    cx.stop_propagation();
                }))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&search.input).small().appearance(false).prefix(
                            Icon::new(Lucide::Search)
                                .xsmall()
                                .text_color(theme.muted_foreground),
                        ),
                    ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(if has_query && count == 0 {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(status),
                )
                .child(
                    crate::design::compact_button("chat-search-case")
                        .icon(Lucide::CaseSensitive)
                        .ghost()
                        .selected(search.case_sensitive)
                        .toggled(search.case_sensitive)
                        .accessibility_label("Match case")
                        .tooltip("Match case")
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_search_case(cx))),
                )
                .child(
                    crate::design::compact_button("chat-search-previous")
                        .icon(Lucide::ChevronUp)
                        .ghost()
                        .disabled(count == 0)
                        .accessibility_label("Previous match")
                        .tooltip_with_action("Previous match", &crate::FindPrevious, None)
                        .on_click(cx.listener(|this, _, _, cx| this.chat_search_step(-1, cx))),
                )
                .child(
                    crate::design::compact_button("chat-search-next")
                        .icon(Lucide::ChevronDown)
                        .ghost()
                        .disabled(count == 0)
                        .accessibility_label("Next match")
                        .tooltip_with_action("Next match", &crate::FindNext, None)
                        .on_click(cx.listener(|this, _, _, cx| this.chat_search_step(1, cx))),
                )
                .child(
                    crate::design::compact_button("chat-search-close")
                        .icon(Lucide::X)
                        .ghost()
                        .accessibility_label("Close search")
                        .tooltip("Close (Esc)")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_chat_search(window, cx)),
                        ),
                )
                .into_any_element(),
        )
    }
}
