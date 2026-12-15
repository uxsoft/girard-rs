//! The card of a session's container being prepared: the image build's
//! output as it comes, and Stop, Retry or Cancel on the latest one.

use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName as Lucide;

use super::setup_card::{SetupCard, action_button, times};
use super::*;
use crate::session::ContainerAction;
use crate::store::{ContainerPhase, SetupStatus};

pub(super) struct PrepRow {
    pub status: SetupStatus,
    pub sandbox: String,
    pub phase: ContainerPhase,
    pub output: String,
    pub error: Option<String>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    row: PrepRow,
    expanded: bool,
    cx: &App,
) -> AnyElement {
    let s = session.read(cx);
    let latest = s.last_container_item() == Some(ix) && !s.read_only();
    let waiting = latest && s.preparing_container();
    let running = latest && s.container_preparing_now();
    // A card left running when Girard closed.
    let status = match row.status {
        SetupStatus::Running if !running => SetupStatus::Failed,
        status => status,
    };
    let theme = cx.theme();
    let (icon, title) = match (status, row.phase) {
        (SetupStatus::Running, ContainerPhase::Building) => (
            None,
            format!("Building the “{}” sandbox image", row.sandbox),
        ),
        (SetupStatus::Running, ContainerPhase::Starting) => {
            (None, format!("Starting the “{}” sandbox", row.sandbox))
        }
        (SetupStatus::Done, _) => (
            Some(Icon::new(IconName::CircleCheck).text_color(theme.success)),
            format!("The “{}” sandbox is running", row.sandbox),
        ),
        (_, ContainerPhase::Building) => (
            Some(Icon::new(Lucide::CircleX).text_color(theme.danger)),
            format!("Couldn't build the “{}” sandbox image", row.sandbox),
        ),
        _ => (
            Some(Icon::new(Lucide::CircleX).text_color(theme.danger)),
            format!("The “{}” sandbox didn't start", row.sandbox),
        ),
    };
    let (since, took) = times(row.started_at, row.finished_at);
    let subtitle = match (status, took) {
        (SetupStatus::Running, _) => format!("Since {since} · your message is sent once it runs"),
        (SetupStatus::Done, Some(took)) => format!("Ready in {took}"),
        (SetupStatus::Done, None) => "Ready".into(),
        _ => match (&row.error, row.status) {
            (Some(error), _) => one_line(error, 200),
            (None, SetupStatus::Running) => "Girard closed while it was being prepared".into(),
            (None, _) => "Failed".into(),
        },
    };
    let button = |id, label, action: ContainerAction| {
        action_button(session, ix, id, label, move |s, cx| {
            s.container_action(action, cx)
        })
    };
    let actions = if running {
        vec![
            button("container-stop", "Stop", ContainerAction::Stop)
                .tooltip("Stop preparing the container")
                .into_any_element(),
        ]
    } else if waiting && status == SetupStatus::Failed {
        vec![
            button("container-retry", "Retry", ContainerAction::Retry)
                .primary()
                .tooltip("Build and start the container again, then send the message")
                .into_any_element(),
            button("container-cancel", "Cancel", ContainerAction::Cancel)
                .tooltip("Keep the message in the queue without sending it")
                .into_any_element(),
        ]
    } else {
        Vec::new()
    };
    SetupCard {
        session,
        ix,
        kind: "container",
        icon,
        title,
        subtitle,
        actions,
        waiting,
        command: None,
        output: &row.output,
        expanded,
    }
    .render(cx)
}
