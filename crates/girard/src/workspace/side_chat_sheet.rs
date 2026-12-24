//! The side chat's sheet: one look for `/btw` (over the composer, seeing the
//! session) and the palette's Chat (centred, no project). It floats over
//! the main pane and never blocks it.

use super::*;
use crate::design::{KeyOn, key_hint};
use crate::model_picker::ModelPicker;
use crate::provider_hub::SideChatChoice;
use crate::side_chat::{Scope, SideChat, Status};
use gpui_kit::component::kbd::Kbd;
use std::cell::Cell;

/// Where the sheet sits in the main pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Anchor {
    /// Above the composer of the session it is about.
    OverComposer,
    /// Near the top, over whatever the pane shows.
    Centered,
}

pub(crate) struct SideChatSheet {
    pub(super) chat: Entity<SideChat>,
    input: Entity<TextareaState>,
    /// The models it can switch to, kept up to date with the providers.
    choices: Rc<Vec<SideChatChoice>>,
    workspace: WeakEntity<Workspace>,
    /// Where the header was grabbed, for the workspace that moves the panel.
    grab: Rc<Cell<Point<Pixels>>>,
    /// The panel has been dragged from its default place.
    floating: Rc<Cell<bool>>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl SideChatSheet {
    pub(super) fn new(
        chat: Entity<SideChat>,
        hub: Entity<ProviderHub>,
        workspace: WeakEntity<Workspace>,
        grab: Rc<Cell<Point<Pixels>>>,
        floating: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = match chat.read(cx).scope {
            Scope::Free => "Ask anything…",
            Scope::Session { .. } => "Ask a follow-up…",
        };
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .placeholder(placeholder)
                .submit_on_enter(true)
        });
        let scroll = ScrollHandle::new();
        let subscriptions =
            vec![
                cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                    match event {
                        InputEvent::PressEnter {
                            shift: false,
                            secondary: true,
                            ..
                        } => this.steer(window, cx),
                        InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                        _ => {}
                    }
                }),
                cx.observe(&hub, |this, hub, cx| {
                    this.choices = Rc::new(hub.read(cx).side_chat_choices());
                    cx.notify();
                }),
                cx.observe(&chat, |this, _, cx| {
                    // Follow the answer as it streams, unless the user has
                    // scrolled up to read. The handle still holds the last
                    // layout, from before this change.
                    if at_bottom(&this.scroll) {
                        this.scroll.scroll_to_bottom();
                    }
                    cx.notify();
                }),
            ];
        let choices = Rc::new(hub.read(cx).side_chat_choices());
        Self {
            chat,
            input,
            choices,
            workspace,
            grab,
            floating,
            scroll,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn input(&self) -> Entity<TextareaState> {
        self.input.clone()
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() || self.chat.read(cx).busy() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.chat.update(cx, |c, cx| c.send(text, cx));
        self.scroll.scroll_to_bottom();
    }

    /// Runs `f` on the workspace once nothing is being updated.
    ///
    /// Every call from the sheet into the workspace goes through here, and
    /// so through `Window::defer`: never `cx.defer_in`, which still holds
    /// this sheet while it runs, nor a direct `update`. The workspace may
    /// touch this sheet (gpui panics on an entity leased twice), and the
    /// ✕ that crashed Girard did just that.
    fn with_workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            workspace.update(cx, |w, cx| f(w, window, cx)).ok();
        });
    }

    /// Hands the last answer to the session's composer, as a quote.
    fn steer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chat = self.chat.read(cx);
        let (Some(session_id), Some(answer)) = (chat.session_id(), chat.last_answer()) else {
            return;
        };
        let (session_id, answer) = (session_id.to_string(), answer.to_string());
        self.with_workspace(window, cx, move |w, window, cx| {
            w.steer_with_side_answer(&session_id, &answer, window, cx)
        });
    }

    /// Shrinks the chat to its chip; it keeps going.
    fn minimize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.chat.read(cx).id;
        self.with_workspace(window, cx, move |w, window, cx| {
            w.minimize_side_chat(id, window, cx)
        });
    }

    fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.chat.read(cx).id;
        self.with_workspace(window, cx, move |w, window, cx| {
            w.discard_side_chat(id, window, cx)
        });
    }

    /// Puts the panel back where it first opens.
    fn reset_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_workspace(window, cx, |w, _, cx| w.reset_side_chat_frame(cx));
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let chat = self.chat.read(cx);
        let (title, about) = match &chat.scope {
            Scope::Free => (
                "Chat".to_string(),
                "no project · no files, no tools".to_string(),
            ),
            Scope::Session { title, .. } if chat.session_gone => (
                "Aside".to_string(),
                format!("{title} was closed · no files, no tools"),
            ),
            Scope::Session { title, .. } => (
                "Aside".to_string(),
                format!("sees {title} · no files, no tools"),
            ),
        };
        let token = matches!(chat.scope, Scope::Session { .. }).then(|| {
            div()
                .flex_shrink_0()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(5.))
                .bg(brand.accent_soft)
                .text_color(brand.accent_text)
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .child("/btw")
        });
        let choices = self.choices.clone();
        let models: std::sync::Arc<[ModelChoice]> =
            choices.iter().map(|c| c.choice.clone()).collect();
        let (provider, model) = chat
            .model
            .as_ref()
            .map(|m| {
                (
                    m.choice.provider_id.clone(),
                    Some(m.choice.model.id.clone()),
                )
            })
            .unwrap_or_default();
        let picked = self.chat.downgrade();
        let picker = ModelPicker::new("side-chat-model", models, &provider, model.as_deref())
            .placeholder("No model")
            .tooltip("The model this chat asks")
            .max_w(px(200.))
            .on_select(move |choice, _, cx| {
                let Some(found) = choices.iter().find(|c| c.choice == *choice).cloned() else {
                    return;
                };
                picked.update(cx, |c, cx| c.set_model(found, cx)).ok();
            });
        let grab = self.grab.clone();
        let reset = self.floating.get().then(|| {
            design::compact_button("side-chat-reset")
                .icon(Lucide::RotateCcw)
                .ghost()
                .tooltip("Put the panel back")
                .on_click(cx.listener(|this, _, window, cx| this.reset_frame(window, cx)))
        });
        let header = h_flex()
            .id("side-chat-header")
            .flex_shrink_0()
            .h(px(44.))
            .gap_2()
            .pl_4()
            .pr_2()
            .border_b_1()
            .border_color(theme.border)
            .cursor(CursorStyle::OpenHand)
            // The workspace moves the panel; the header only says where it
            // was grabbed.
            .on_drag(
                super::side_chats::SideChatMove(grab),
                |payload, offset, _, cx| {
                    payload.0.set(offset);
                    cx.new(|_| payload.clone())
                },
            )
            .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.reset_frame(window, cx);
                }
            }))
            .children(token)
            .child(div().flex_shrink_0().text_sm().font_semibold().child(title))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(about),
            )
            .child(
                // Clicks on the controls don't grab the panel.
                h_flex()
                    .flex_shrink_0()
                    .gap_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(picker)
                    .children(reset)
                    .child(
                        design::compact_button("side-chat-minimize")
                            .icon(Lucide::Minus)
                            .ghost()
                            .tooltip("Minimize · Esc")
                            .on_click(cx.listener(|this, _, window, cx| this.minimize(window, cx))),
                    )
                    .child(
                        design::compact_button("side-chat-close")
                            .icon(Lucide::X)
                            .ghost()
                            .tooltip("Discard this chat")
                            .on_click(cx.listener(|this, _, window, cx| this.discard(window, cx))),
                    ),
            );
        #[cfg(test)]
        let header = header.test_support();
        header
    }

    fn body(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let chat = self.chat.read(cx);
        let cwd = std::env::temp_dir();
        let empty = chat.turns.is_empty() && chat.folded == 0;
        let hint = match &chat.scope {
            Scope::Free => "Ask anything. Files and tools stay out of it, and the chat is forgotten when Girard quits.".to_string(),
            Scope::Session { title, .. } => format!(
                "Ask about {title}. The agent won't see this, and the chat is forgotten when Girard quits."
            ),
        };
        let waiting = matches!(chat.status, Status::Streaming | Status::Summarising)
            && chat
                .turns
                .last()
                .is_none_or(|t| t.user || t.text.is_empty());
        let waiting_label = match chat.status {
            Status::Summarising => "Summarising earlier turns…",
            _ => "Thinking…",
        };
        let failed = match &chat.status {
            Status::Failed(e) => Some(e.clone()),
            _ => None,
        };
        let turns: Vec<AnyElement> = chat
            .turns
            .iter()
            .enumerate()
            .filter(|(_, t)| t.user || !t.text.is_empty())
            .map(|(ix, t)| {
                if t.user {
                    div()
                        .self_end()
                        .max_w(relative(0.8))
                        .px_3()
                        .py_2()
                        .rounded(theme.radius_lg)
                        .bg(theme.muted)
                        .text_sm()
                        .child(t.text.clone())
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .text_sm()
                        .child(crate::markdown::markdown(
                            ("side-chat-answer", chat.id as usize * 10_000 + ix),
                            t.text.clone(),
                            &cwd,
                        ))
                        .into_any_element()
                }
            })
            .collect();
        v_flex()
            .id("side-chat-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px_5()
            .py_4()
            .gap_3()
            .when(empty, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(hint),
                )
            })
            .when(chat.folded > 0, |d| {
                d.child(
                    h_flex()
                        .h(px(28.))
                        .px_2()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("So far · {} turns summarised", chat.folded)),
                )
            })
            .children(turns)
            .when(waiting, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(waiting_label),
                )
            })
            .when_some(failed, |d, error| {
                d.child(
                    h_flex()
                        .gap_2()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(div().min_w_0().flex_1().child(error))
                        .child(
                            design::compact_button("side-chat-retry")
                                .label("Retry")
                                .secondary()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.chat.update(cx, |c, cx| c.retry(cx))
                                })),
                        ),
                )
            })
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let os = cx.platform_info().os;
        let key = |keys: &str| Kbd::format(&crate::keystroke(keys, os).unwrap());
        let hint = |key: String, does: &'static str, cx: &App| {
            h_flex()
                .gap_1p5()
                .child(key_hint(key, KeyOn::Plain, cx))
                .child(does)
        };
        let chat = self.chat.read(cx);
        let busy = chat.busy();
        let about_session = matches!(chat.scope, Scope::Session { .. }) && !chat.session_gone;
        let sheet = cx.weak_entity();
        let stop = cx.weak_entity();
        v_flex()
            .flex_shrink_0()
            .gap_2()
            .px_3()
            .pt_2()
            .pb_3()
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .py_1()
                            .child(Textarea::new(&self.input).appearance(false)),
                    )
                    .child(
                        SendButton::new("side-chat-send", busy)
                            .on_send(move |_, window, cx| {
                                sheet.update(cx, |s, cx| s.send(window, cx)).ok();
                            })
                            .on_stop(move |_, _, cx| {
                                stop.update(cx, |s, cx| s.chat.update(cx, |c, cx| c.cancel(cx)))
                                    .ok();
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint(key("escape"), "Minimize", cx))
                    .when(about_session, |d| {
                        d.child(hint(
                            key("secondary-enter"),
                            "Quote the answer to the agent",
                            cx,
                        ))
                    })
                    .child(
                        // Gives way first in a narrow panel.
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .justify_end()
                            .child(div().min_w_0().truncate().child("Kept until Girard quits")),
                    ),
            )
    }
}

/// How near the end still counts as at it, in pixels.
const FOLLOW_SLACK: f32 = 24.;

/// The list is scrolled to its end (or doesn't scroll at all).
fn at_bottom(scroll: &ScrollHandle) -> bool {
    let (offset, max) = (scroll.offset(), scroll.max_offset());
    f32::from(-offset.y) >= f32::from(max.y) - FOLLOW_SLACK
}

impl Focusable for SideChatSheet {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SideChatSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn means shown, and it draws again for every change to the
        // chat: what has arrived once it is idle has been seen. Not while it
        // answers, so an answer minimised half-way still marks its chip.
        let chat = self.chat.read(cx);
        if !chat.busy() && chat.seen_turns != chat.turns_so_far() {
            // Quietly: nothing drawn shows it, and the chip reads it when
            // it next draws.
            self.chat.update(cx, |c, _| c.seen_turns = c.turns_so_far());
        }
        let theme = cx.theme().clone();
        v_flex()
            .id("side-chat-sheet")
            .track_focus(&self.focus)
            .size_full()
            .overflow_hidden()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .shadow_md()
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.minimize(window, cx);
            }))
            // Clicks stay in the sheet, off the transcript under it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(self.header(cx))
            .child(self.body(cx))
            .child(self.footer(cx))
    }
}
