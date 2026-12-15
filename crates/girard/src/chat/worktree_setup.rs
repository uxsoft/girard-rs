//! The card of a ticket worktree's setup: what it runs, its output as it
//! comes, and Stop, Retry or Continue on the latest one.

use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName as Lucide;

use super::setup_card::{SetupCard, action_button, times};
use super::*;
use crate::session::SetupAction;
use crate::store::SetupStatus;

pub(super) struct SetupRow {
    pub status: SetupStatus,
    pub command: String,
    pub output: String,
    pub exit: Option<i32>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// What the card's heading says under its title.
fn subtitle(row: &SetupRow) -> String {
    let (started, took) = times(row.started_at, row.finished_at);
    match (row.status, took) {
        (SetupStatus::Running, _) => {
            format!("Running since {started} · the agent starts when it finishes")
        }
        (SetupStatus::Done, Some(took)) => format!("Finished in {took}"),
        (SetupStatus::Failed, Some(took)) => match row.exit {
            Some(code) => format!("Failed with exit code {code} after {took}"),
            None => format!("Failed after {took}"),
        },
        (SetupStatus::Failed, None) => "Failed".into(),
        (SetupStatus::Skipped, _) => "Failed; the agent went on without it".into(),
        (SetupStatus::Done, None) => "Finished".into(),
    }
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    row: SetupRow,
    expanded: bool,
    cx: &App,
) -> AnyElement {
    let s = session.read(cx);
    let latest = s.last_setup_item() == Some(ix) && !s.read_only();
    let theme = cx.theme();
    let (icon, title) = match row.status {
        SetupStatus::Running => (None, "Setting up the worktree"),
        SetupStatus::Done => (
            Some(Icon::new(IconName::CircleCheck).text_color(theme.success)),
            "Worktree set up",
        ),
        SetupStatus::Failed => (
            Some(Icon::new(Lucide::CircleX).text_color(theme.danger)),
            "Worktree setup failed",
        ),
        SetupStatus::Skipped => (
            Some(Icon::new(Lucide::SkipForward).text_color(theme.muted_foreground)),
            "Worktree setup skipped",
        ),
    };
    let button = |id, label, action: SetupAction| {
        action_button(session, ix, id, label, move |s, cx| {
            s.request_setup_action(action, cx)
        })
    };
    let actions = match (latest, row.status) {
        (true, SetupStatus::Running) => vec![
            button("setup-stop", "Stop", SetupAction::Stop)
                .tooltip("Stop the setup script")
                .into_any_element(),
        ],
        (true, SetupStatus::Failed) => vec![
            button("setup-retry", "Retry setup", SetupAction::Retry)
                .primary()
                .tooltip("Copy the files and run the setup script again")
                .into_any_element(),
            button("setup-continue", "Continue anyway", SetupAction::Continue)
                .tooltip("Start the agent without a finished setup")
                .into_any_element(),
        ],
        _ => Vec::new(),
    };
    SetupCard {
        session,
        ix,
        kind: "setup",
        icon,
        title: title.into(),
        subtitle: subtitle(&row),
        actions,
        waiting: latest && row.status != SetupStatus::Done,
        command: Some(&row.command),
        output: &row.output,
        expanded,
    }
    .render(cx)
}
