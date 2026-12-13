//! The card of a session's container being prepared: the image build's
//! output as it comes, and Stop, Retry or Cancel on the latest one.

use crate::design::px;
use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName as Lucide;

use super::*;
use crate::session::ContainerAction;
use crate::store::{ContainerPhase, SetupStatus};

/// Output lines shown until the card is expanded.
const COLLAPSED_LINES: usize = 12;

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
    let sid = s.record.id.clone();
    let latest = s.last_container_item() == Some(ix) && !s.read_only();
    let waiting = latest && s.preparing_container();
    let running = latest && s.container_preparing_now();
    // A card left running when Girard closed.
    let status = match row.status {
        SetupStatus::Running if !running => SetupStatus::Failed,
        status => status,
    };
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let muted = theme.muted_foreground;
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
    let since = row
        .started_at
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string();
    let took = row
        .finished_at
        .map(|finished| format_elapsed((finished - row.started_at).to_std().unwrap_or_default()));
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
    let lines = if expanded {
        usize::MAX
    } else {
        COLLAPSED_LINES
    };
    let (shown, hidden) = worktree_setup::tail(&row.output, lines);
    let toggle = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
        }
    };
    let button = |id: &'static str, label: &'static str, action: ContainerAction| {
        let session = session.clone();
        crate::design::compact_button((id, ix))
            .label(label)
            .xsmall()
            .on_click(move |_, _, cx| {
                session.update(cx, |s, cx| s.container_action(action, cx));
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
    card(&theme, waiting, cx)
        .text_sm()
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .size(px(24.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.))
                        .bg(brand.accent_soft)
                        .child(match icon {
                            Some(icon) => icon.xsmall().into_any_element(),
                            None => Spinner::new().xsmall().into_any_element(),
                        }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().font_semibold().child(title))
                        .child(div().text_xs().text_color(muted).child(subtitle)),
                )
                .children(actions),
        )
        .when(!shown.is_empty(), |c| {
            c.child(mono_block(
                SharedString::from(format!("container-output-{sid}-{ix}")),
                shown.to_string(),
                cx,
            ))
        })
        .when(hidden > 0 || expanded, |c| {
            c.child(
                div()
                    .id(SharedString::from(format!("container-expand-{sid}-{ix}")))
                    .text_xs()
                    .text_color(muted)
                    .cursor_pointer()
                    .hover(|d| d.text_color(theme.foreground))
                    .on_click(toggle)
                    .child(if expanded {
                        "Show less".to_string()
                    } else {
                        format!("Show {hidden} earlier lines")
                    }),
            )
        })
        .into_any_element()
}
