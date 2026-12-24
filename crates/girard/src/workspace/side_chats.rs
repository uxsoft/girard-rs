//! This run's side chats: opened by `/btw` and the command palette, shown
//! one at a time in a sheet over the main pane, and forgotten when Girard
//! quits. Nothing here is saved.

use super::side_chat_sheet::{Anchor, SideChatSheet};
use super::*;
use crate::side_chat::{self, Scope, SideChat, digest};
use std::cell::Cell;

/// The widest the sheet gets.
const SHEET_WIDTH: f32 = 760.;
/// Room left for the composer under a sheet that sits over it, until the
/// composer has been measured.
const COMPOSER_ROOM: f32 = 124.;
/// The gap between a sheet and the composer under it.
const COMPOSER_GAP: f32 = 8.;
/// The least a sheet over the composer keeps of its height.
const SHEET_MIN_HEIGHT: f32 = 160.;

/// A chat and its sheet, with what the workspace needs of the sheet kept
/// beside it: the workspace never reads a sheet, which may be the one
/// calling it (gpui panics on reading an entity that is being updated).
#[derive(Clone)]
struct Slot {
    id: u64,
    chat: Entity<SideChat>,
    input: Entity<TextareaState>,
    sheet: Entity<SideChatSheet>,
}

pub(crate) struct SideChats {
    /// Each chat's slot; its sheet keeps its draft while hidden. Newest
    /// last.
    sheets: Vec<Slot>,
    shown: Option<(Slot, Anchor)>,
    next_id: u64,
    /// The session composer's height as last drawn, in pixels.
    composer_room: Rc<Cell<f32>>,
}

impl Default for SideChats {
    fn default() -> Self {
        Self {
            sheets: Vec::new(),
            shown: None,
            next_id: 0,
            composer_room: Rc::new(Cell::new(COMPOSER_ROOM)),
        }
    }
}

impl SideChats {
    pub(super) fn composer_room(&self) -> Rc<Cell<f32>> {
        self.composer_room.clone()
    }
}

/// Measures the session composer, so a sheet over it ends above it; a
/// change draws the window again.
pub(super) fn composer_height_probe(room: Rc<Cell<f32>>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let now = f32::from(bounds.size.height);
            if (room.replace(now) - now).abs() > 0.5 {
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// A chat as the command palette lists it.
pub(crate) struct SideChatEntry {
    pub id: u64,
    pub title: String,
    /// The session's title, for a `/btw` chat.
    pub about: Option<String>,
    pub opened: std::time::Instant,
}

impl Workspace {
    /// Opens a chat about `session` (or about nothing), asking `first` when
    /// it isn't empty. `/btw` with nothing to ask reopens the session's
    /// latest chat.
    pub(crate) fn open_side_chat(
        &mut self,
        session: Option<Entity<Session>>,
        first: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first = first.trim().to_string();
        if first.is_empty()
            && let Some(session) = &session
        {
            let id = session.read(cx).id().to_string();
            let latest = self
                .side_chats
                .sheets
                .iter()
                .rev()
                .find(|s| s.chat.read(cx).session_id() == Some(id.as_str()))
                .cloned();
            if let Some(slot) = latest {
                self.show_sheet(slot, window, cx);
                return;
            }
        }
        let (scope, digest, prefer) = match &session {
            Some(session) => {
                let r = &session.read(cx).record;
                (
                    Scope::Session {
                        session_id: r.id.clone(),
                        title: r.title.clone(),
                    },
                    Some(digest::digest(r.items.peek().iter(), digest::BUDGET_CHARS)),
                    Some(r.setup.provider.clone()),
                )
            }
            None => (Scope::Free, None, None),
        };
        let model =
            side_chat::default_choice(&self.hub.read(cx).side_chat_choices(), prefer.as_deref());
        self.side_chats.next_id += 1;
        let id = self.side_chats.next_id;
        let chat = cx.new(|_| SideChat::new(id, scope, digest, model));
        let (hub, workspace) = (self.hub.clone(), cx.weak_entity());
        let sheet = cx.new(|cx| SideChatSheet::new(chat.clone(), hub, workspace, window, cx));
        // Just made, so nothing is updating it.
        let input = sheet.read(cx).input();
        let slot = Slot {
            id,
            chat: chat.clone(),
            input,
            sheet,
        };
        self.side_chats.sheets.push(slot.clone());
        self.show_sheet(slot, window, cx);
        if !first.is_empty() {
            chat.update(cx, |c, cx| c.send(first, cx));
        }
    }

    /// Shows the chat with `id` again.
    pub(crate) fn show_side_chat(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let slot = self.side_chats.sheets.iter().find(|s| s.id == id).cloned();
        if let Some(slot) = slot {
            self.show_sheet(slot, window, cx);
        }
    }

    /// Puts the chat away; it keeps going and stays listed.
    pub(crate) fn hide_side_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.side_chats.shown.take().is_some() {
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    /// Forgets the chat with `id`, stopping whatever it was doing.
    pub(crate) fn discard_side_chat(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let chats = &mut self.side_chats;
        let Some(ix) = chats.sheets.iter().position(|s| s.id == id) else {
            return;
        };
        let slot = chats.sheets.remove(ix);
        if chats.shown.as_ref().is_some_and(|(s, _)| s.id == id) {
            chats.shown = None;
            self.focus_composer(window, cx);
        }
        // Stop it now, rather than whenever the last handle to it goes.
        slot.chat.update(cx, |c, cx| c.cancel(cx));
        cx.notify();
    }

    /// Puts `answer` in the composer of the session it came from, as a quote
    /// to send on, and hides the chat.
    pub(crate) fn steer_with_side_answer(
        &mut self,
        session_id: &str,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.session_by_id(session_id, cx) else {
            window.push_notification("That session is closed.", cx);
            return;
        };
        if session.read(cx).read_only() {
            window.push_notification("That session can't take messages.", cx);
            return;
        }
        if self.active.as_ref() != Some(&session) {
            self.activate(session, window, cx);
        }
        let quoted: String = answer.trim().lines().map(|l| format!("> {l}\n")).collect();
        let draft = self.composer.read(cx).value().to_string();
        let text = if draft.trim().is_empty() {
            format!("{quoted}\n")
        } else {
            format!("{}\n\n{quoted}\n", draft.trim_end())
        };
        self.composer
            .update(cx, |c, cx| c.set_value(text, window, cx));
        self.side_chats.shown = None;
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// This run's chats, newest first.
    pub(crate) fn side_chat_entries(&self, cx: &App) -> Vec<SideChatEntry> {
        self.side_chats
            .sheets
            .iter()
            .rev()
            .map(|s| {
                let c = s.chat.read(cx);
                SideChatEntry {
                    id: c.id,
                    title: c.label(),
                    about: match &c.scope {
                        Scope::Session { title, .. } => Some(title.clone()),
                        Scope::Free => None,
                    },
                    opened: c.opened_at,
                }
            })
            .collect()
    }

    /// Shows `slot`'s sheet: over the composer when its session is in view,
    /// else centred.
    fn show_sheet(&mut self, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        let session_id = slot.chat.read(cx).session_id().map(str::to_string);
        let in_view = matches!(
            (&session_id, self.pane()),
            (Some(id), MainPane::Session(s)) if s.read(cx).id() == id
        );
        let anchor = if in_view {
            Anchor::OverComposer
        } else {
            Anchor::Centered
        };
        slot.input.update(cx, |i, cx| i.focus(window, cx));
        self.side_chats.shown = Some((slot, anchor));
        cx.notify();
    }

    /// Notes on `chat` whether its session is still there, as it can be
    /// archived or deleted while the chat is shown.
    fn mark_gone_session(&self, chat: &Entity<SideChat>, cx: &mut Context<Self>) {
        let Some(id) = chat.read(cx).session_id().map(str::to_string) else {
            return;
        };
        let gone = self.session_by_id(&id, cx).is_none();
        if chat.read(cx).session_gone != gone {
            chat.update(cx, |c, cx| {
                c.session_gone = gone;
                cx.notify();
            });
        }
    }

    /// The main pane, with the shown chat's sheet over it.
    pub(super) fn render_main_with_side_chat(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let main = self.render_main(window, cx);
        let Some((Slot { chat, sheet, .. }, anchor)) = self.side_chats.shown.clone() else {
            return main;
        };
        self.mark_gone_session(&chat, cx);
        // A `/btw` sheet over a session no longer in view moves to the
        // middle.
        let anchor = match anchor {
            Anchor::OverComposer => {
                let id = chat.read(cx).session_id().map(str::to_string);
                match (id, self.pane()) {
                    (Some(id), MainPane::Session(s)) if s.read(cx).id() == id => {
                        Anchor::OverComposer
                    }
                    _ => Anchor::Centered,
                }
            }
            a => a,
        };
        let composer_room = self.side_chats.composer_room.get() + COMPOSER_GAP;
        let layer = div()
            .absolute()
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .px_8()
            .map(|d| match anchor {
                // As high as the pane allows over a tall composer, but
                // never over it.
                Anchor::OverComposer => d
                    .top(relative(0.18))
                    .bottom(px(composer_room))
                    .min_h(px(SHEET_MIN_HEIGHT)),
                Anchor::Centered => d.top(px(64.)).bottom(relative(0.16)),
            })
            .child(
                div()
                    .w_full()
                    .max_w(design::layout_px(SHEET_WIDTH))
                    .h_full()
                    .child(sheet),
            );
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(main)
            .child(crate::motion::enter(layer, "side-chat-enter"))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::side_chat::Status;
    use crate::store::ChatItem;
    use crate::workspace::qol_tests::Fixture;

    fn shown(f: &mut Fixture) -> Option<(Entity<SideChat>, Anchor)> {
        f.update(|w, _, _| {
            w.side_chats
                .shown
                .as_ref()
                .map(|(s, a)| (s.chat.clone(), *a))
        })
    }

    fn listed(f: &mut Fixture) -> Vec<(String, Vec<String>)> {
        f.update(|w, _, cx| {
            let palette = w.palette.as_ref().and_then(|p| p.upgrade());
            palette.map_or_else(Vec::new, |p| p.read(cx).listed())
        })
    }

    #[::core::prelude::v1::test]
    fn btw_and_the_palette_open_side_chats() {
        let mut f = Fixture::new();
        let session = f.session.clone();

        // `/btw` opens a chat about the session over its composer, and the
        // question never reaches the agent.
        f.update(|w, window, cx| {
            w.focus_composer(window, cx);
            w.composer
                .update(cx, |c, cx| c.set_value("/btw why jitter?", window, cx));
            w.send(window, cx);
        });
        let (chat, anchor) = shown(&mut f).expect("a sheet");
        assert_eq!(anchor, Anchor::OverComposer);
        f.update(|w, _, cx| {
            assert_eq!(w.composer.read(cx).value().to_string(), "");
            let c = chat.read(cx);
            assert!(
                matches!(&c.scope, Scope::Session { title, .. } if title == "Fix the login"),
                "{:?}",
                c.scope
            );
            assert_eq!(c.turns[0].text, "why jitter?");
            // No provider is connected in tests.
            assert!(matches!(c.status, Status::Failed(_)), "{:?}", c.status);
            let asked = session
                .read(cx)
                .record
                .items
                .iter()
                .any(|i| matches!(i, ChatItem::User { text, .. } if text.contains("jitter")));
            assert!(!asked);
        });

        // Esc puts it away; it stays listed.
        f.press("escape");
        assert!(shown(&mut f).is_none());
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 1);

        // `/btw` with nothing to ask brings it back.
        f.update(|w, window, cx| {
            w.composer
                .update(cx, |c, cx| c.set_value("/btw", window, cx));
            w.send(window, cx);
        });
        assert_eq!(shown(&mut f).map(|(c, _)| c), Some(chat.clone()));
        f.press("escape");

        // The palette asks with what was typed, with no project or about
        // the session in view: after what matches, or first when nothing
        // does, so Enter asks.
        f.press(crate::COMMAND_PALETTE_KEY);
        f.press("l o g");
        let sections = listed(&mut f);
        assert_ne!(sections[0].0, "Chat");
        assert!(sections.iter().any(|(h, _)| h == "Chat"));
        f.press("escape escape");
        f.press(crate::COMMAND_PALETTE_KEY);
        f.press("z q");
        let first = listed(&mut f).into_iter().next().unwrap();
        assert_eq!(
            first,
            (
                "Chat".to_string(),
                vec![
                    "Ask: zq".to_string(),
                    "Ask about Fix the login: zq".to_string()
                ]
            )
        );
        f.press("enter");
        let (free, anchor) = shown(&mut f).expect("a sheet");
        assert_eq!(anchor, Anchor::Centered);
        f.update(|w, _, cx| {
            let c = free.read(cx);
            assert_eq!(c.scope, Scope::Free);
            assert_eq!(c.turns[0].text, "zq");
            assert!(
                w.settings
                    .ui
                    .recent_targets
                    .iter()
                    .all(|k| !k.contains("chat"))
            );
        });

        // With nothing typed, this run's chats are listed, newest first.
        f.press("escape");
        f.press(crate::COMMAND_PALETTE_KEY);
        let chats = listed(&mut f)
            .into_iter()
            .find(|(h, _)| h == "Open chats")
            .expect("open chats");
        assert_eq!(chats.1, ["zq", "why jitter?"]);
        f.press("escape");

        // ✕ forgets a chat.
        let id = f.update(|_, _, cx| free.read(cx).id);
        f.update(|w, window, cx| w.discard_side_chat(id, window, cx));
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 1);
    }

    /// Opens a `/btw` chat, its input focused.
    fn open_btw(f: &mut Fixture) -> Entity<SideChat> {
        f.update(|w, window, cx| {
            w.focus_composer(window, cx);
            w.composer
                .update(cx, |c, cx| c.set_value("/btw why jitter?", window, cx));
            w.send(window, cx);
        });
        shown(f).expect("a sheet").0
    }

    fn composer_focused(f: &mut Fixture) -> bool {
        f.update(|w, window, cx| w.composer.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Esc, the quote's key and the ✕ button run inside the sheet and call
    /// back into the workspace, which must not find the sheet still being
    /// updated. Driven as the user does, so a handler that holds the sheet
    /// again fails here.
    #[::core::prelude::v1::test]
    fn the_sheet_hides_quotes_and_discards_as_the_user_does() {
        let mut f = Fixture::new();

        // Esc hides; the chat stays listed.
        let chat = open_btw(&mut f);
        f.press("escape");
        assert!(shown(&mut f).is_none());
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 1);
        assert!(composer_focused(&mut f));

        // The quote's key hands the answer to the composer and hides.
        f.update(|w, window, cx| w.show_side_chat(1, window, cx));
        converse(&chat, &mut f);
        f.press("secondary-enter");
        assert!(shown(&mut f).is_none());
        let draft = f.update(|w, _, cx| w.composer.read(cx).value().to_string());
        assert!(draft.starts_with("> Not yet"), "{draft:?}");

        // ✕ forgets the chat and stops it.
        f.update(|w, window, cx| w.show_side_chat(1, window, cx));
        f.update(|_, _, cx| chat.update(cx, |c, _| c.status = Status::Streaming));
        f.click_on("side-chat-close");
        assert!(shown(&mut f).is_none());
        assert_eq!(f.update(|w, _, cx| w.side_chat_entries(cx).len()), 0);
        assert!(composer_focused(&mut f));
        let status = f.update(|_, _, cx| chat.read(cx).status.clone());
        assert!(matches!(status, Status::Idle), "{status:?}");
    }

    /// A chat with a conversation in it, as a screenshot shows it.
    fn converse(chat: &Entity<SideChat>, f: &mut Fixture) {
        use crate::side_chat::Turn;
        f.update(|_, _, cx| {
            chat.update(cx, |c, cx| {
                c.turns = vec![
                    Turn {
                        user: true,
                        text: "btw, why add jitter on top of exponential backoff?".into(),
                    },
                    Turn {
                        user: false,
                        text: "Without jitter every client that failed together retries \
                               together, so the upstream sees waves. **Full jitter** picks a \
                               random delay in `[0, base·2ⁿ]` and spreads them out."
                            .into(),
                    },
                    Turn {
                        user: true,
                        text: "Does the agent's plan use it?".into(),
                    },
                    Turn {
                        user: false,
                        text: "Not yet: its edit doubles from 500 ms with no randomness.".into(),
                    },
                ];
                c.status = Status::Idle;
                cx.notify();
            })
        });
    }

    #[::core::prelude::v1::test]
    #[ignore = "requires Vulkan; writes screenshots under target/qol-ui-test"]
    fn side_chat_preview() {
        use gpui_kit::component::ThemeMode;
        for (name, mode) in [("light", ThemeMode::Light), ("dark", ThemeMode::Dark)] {
            let mut f = Fixture::drawing(mode, (1200., 760.));
            f.update(|w, window, cx| {
                w.focus_composer(window, cx);
                w.composer
                    .update(cx, |c, cx| c.set_value("/btw why jitter?", window, cx));
                w.send(window, cx);
            });
            let (chat, _) = shown(&mut f).unwrap();
            converse(&chat, &mut f);
            f.screenshot(&format!("side-chat-btw-{name}"));
            f.press("escape");
            f.press(crate::COMMAND_PALETTE_KEY);
            f.press("e x p l a i n space b a c k p r e s s u r e");
            f.screenshot(&format!("side-chat-palette-{name}"));
            f.press("enter");
            f.update(|w, _, cx| w.show_pane(MainPane::Empty, cx));
            f.screenshot(&format!("side-chat-free-{name}"));
        }
    }
}
