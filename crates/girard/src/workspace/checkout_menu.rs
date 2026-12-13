//! Menu items about a ticket's worktree: copying its branch or path, and
//! opening it in an editor.

use super::*;
use crate::{kanban::Ticket, launch};

/// A ticket's worktree on this computer, and the branch checked out there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Checkout {
    branch: String,
    path: PathBuf,
}

impl Checkout {
    /// `ticket`'s worktree; none before it starts, once Done cleaned it up,
    /// or when it is on another computer.
    pub fn of(ticket: &Ticket) -> Option<Self> {
        let here = ticket.prepared && !ticket.remote && ticket.stage != crate::kanban::Stage::Done;
        here.then(|| Self {
            branch: ticket.branch.clone(),
            path: ticket.worktree.clone(),
        })
    }

    /// Adds its items and a separator to `menu`.
    pub fn add_to(&self, menu: PopupMenu) -> PopupMenu {
        let copy = |label: &'static str, icon: Lucide, text: String| {
            PopupMenuItem::new(label)
                .icon(Icon::new(icon))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                })
        };
        launch::editors()
            .iter()
            .fold(
                menu.item(copy(
                    "Copy branch name",
                    Lucide::GitBranch,
                    self.branch.clone(),
                ))
                .item(copy(
                    "Copy worktree path",
                    Lucide::Copy,
                    self.path.display().to_string(),
                )),
                |menu, editor| {
                    let path = self.path.clone();
                    menu.item(
                        PopupMenuItem::new(format!("Open in {}", editor.name))
                            .icon(Icon::new(Lucide::SquareArrowOutUpRight))
                            .on_click(move |_, _, _| launch::open_in_editor(editor, &path)),
                    )
                },
            )
            .separator()
    }
}

impl Workspace {
    /// The worktree of ticket `id`, while it has one here.
    pub(super) fn ticket_checkout(&self, id: &str) -> Option<Checkout> {
        self.workflow
            .tickets
            .iter()
            .find(|t| t.id == id)
            .and_then(Checkout::of)
    }

    /// The worktree `session` works in or, as a code review, reads.
    pub(super) fn session_checkout(&self, session: &Session) -> Option<Checkout> {
        self.session_ticket(session)
            .or_else(|| self.review_ticket(&session.record))
            .and_then(Checkout::of)
    }
}
