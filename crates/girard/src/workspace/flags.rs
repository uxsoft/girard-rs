//! Flags mark sessions and tickets to come back to. A ticket keeps the flag
//! (so it can be flagged before it has a session); other sessions keep it on
//! their record.

use super::*;
use crate::{kanban::Ticket, store::SessionRecord};

/// Whether `session` is flagged: the flag of the ticket it works on, else its own.
fn flag_of(tickets: &[Ticket], session: &SessionRecord) -> bool {
    tickets
        .iter()
        .find(|t| t.session_id == session.id)
        .map_or(session.flagged, |t| t.flagged)
}

/// Gives `incoming`, a copy of `board`'s ticket, the board's flag; whether it
/// had another.
pub(super) fn keep_flag(board: &Ticket, incoming: &mut Ticket) -> bool {
    std::mem::replace(&mut incoming.flagged, board.flagged) != board.flagged
}

/// The menu item that flags or unflags a session or ticket.
pub(super) fn flag_menu_item(
    flagged: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> PopupMenuItem {
    PopupMenuItem::new(if flagged { "Unflag" } else { "Flag" })
        .icon(Icon::new(if flagged {
            Lucide::FlagOff
        } else {
            Lucide::Flag
        }))
        .on_click(on_click)
}

/// The accent-colored flag a flagged row or card shows.
pub(super) fn flag_mark(id: impl Into<SharedString>, cx: &App) -> AnyElement {
    div()
        .id(id.into())
        .size_5()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            Icon::new(Lucide::Flag)
                .xsmall()
                .text_color(design::brand(cx).accent_text),
        )
        .tooltip(|window, cx| {
            gpui_kit::component::tooltip::Tooltip::new("Flagged").build(window, cx)
        })
        .into_any_element()
}

impl Workspace {
    /// The ticket `session` works on, if any.
    pub(super) fn session_ticket(&self, session: &Session) -> Option<&Ticket> {
        self.workflow
            .tickets
            .iter()
            .find(|t| t.session_id == session.id())
    }

    /// Whether `session` is flagged: its ticket's flag, else its own.
    pub(super) fn session_flagged(&self, session: &Session) -> bool {
        flag_of(&self.workflow.tickets, &session.record)
    }

    pub(in crate::workspace) fn set_ticket_flagged(
        &mut self,
        ticket_id: &str,
        flagged: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ticket) = self.ticket_mut(ticket_id) else {
            return;
        };
        ticket.flagged = flagged;
        if let Err(error) = ticket.save() {
            ticket.flagged = !flagged;
            window.push_notification(format!("Could not save ticket: {error:#}"), cx);
        }
        cx.notify();
    }

    /// Flags or unflags `session`, or the ticket it works on. Its place in the
    /// sidebar stays: `updated_at` doesn't change.
    pub(super) fn set_session_flagged(
        &mut self,
        session: &Entity<Session>,
        flagged: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.session_ticket(session.read(cx)).map(|t| t.id.clone()) {
            self.set_ticket_flagged(&id, flagged, window, cx);
            return;
        }
        session.update(cx, |s, _| {
            s.record.flagged = flagged;
            s.save();
        });
        cx.notify();
    }

    /// Whether `session` is flagged, and the click action that toggles it,
    /// for its context menu (built anew each time the menu opens).
    pub(super) fn session_flag_toggle(
        &self,
        session: &Entity<Session>,
        cx: &mut Context<Self>,
    ) -> (
        bool,
        impl Fn(&ClickEvent, &mut Window, &mut App) + Clone + use<>,
    ) {
        let flagged = self.session_flagged(session.read(cx));
        let (this, session) = (cx.entity().downgrade(), session.clone());
        (
            flagged,
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| {
                    this.set_session_flagged(&session, !flagged, window, cx)
                })
                .ok();
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{AgentSetup, ProjectRecord};

    #[::core::prelude::v1::test]
    fn ticket_sessions_follow_their_ticket_and_others_their_record() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut ticket = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
        let mut session = SessionRecord::new(&project, AgentSetup::default());
        session.flagged = true;
        assert!(flag_of(&[ticket.clone()], &session));
        session.id = ticket.session_id.clone();
        assert!(!flag_of(&[ticket.clone()], &session));
        ticket.flagged = true;
        session.flagged = false;
        assert!(flag_of(&[ticket], &session));
    }

    #[::core::prelude::v1::test]
    fn stale_ticket_copies_keep_the_boards_flag() {
        let project = ProjectRecord::new("P".into(), "/tmp/p".into());
        let mut board = Ticket::new(&project, "T".into(), "P".into(), AgentSetup::default());
        let mut stale = board.clone();
        board.flagged = true;
        assert!(keep_flag(&board, &mut stale));
        assert!(stale.flagged);
        assert!(!keep_flag(&board, &mut stale));
    }
}
