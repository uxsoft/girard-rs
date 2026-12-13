//! The card of a ticket worktree's setup: what it runs, its output as it
//! comes, and Stop, Retry or Continue on the latest one.

use crate::design::px;
use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName as Lucide;

use super::*;
use crate::session::SetupAction;
use crate::store::SetupStatus;

/// Output lines shown until the card is expanded.
const COLLAPSED_LINES: usize = 12;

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
    let started = row
        .started_at
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string();
    let took = row
        .finished_at
        .map(|finished| format_elapsed((finished - row.started_at).to_std().unwrap_or_default()));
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

/// The last `lines` lines of `text`, and how many came before them.
pub(super) fn tail(text: &str, lines: usize) -> (&str, usize) {
    let text = text.trim_end();
    let total = text.lines().count();
    if total <= lines {
        return (text, 0);
    }
    let skip = total - lines;
    let start = text
        .match_indices('\n')
        .nth(skip - 1)
        .map_or(0, |(ix, _)| ix + 1);
    (&text[start..], skip)
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    row: SetupRow,
    expanded: bool,
    cx: &App,
) -> AnyElement {
    let s = session.read(cx);
    let sid = s.record.id.clone();
    let latest = s.last_setup_item() == Some(ix) && !s.read_only();
    let theme = cx.theme().clone();
    let brand = design::brand(cx);
    let muted = theme.muted_foreground;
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
            Some(Icon::new(Lucide::SkipForward).text_color(muted)),
            "Worktree setup skipped",
        ),
    };
    let lines = if expanded {
        usize::MAX
    } else {
        COLLAPSED_LINES
    };
    let (shown, hidden) = tail(&row.output, lines);
    let toggle = {
        let session = session.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
        }
    };
    let button = |id: &'static str, label: &'static str, action: SetupAction| {
        let session = session.clone();
        crate::design::compact_button((id, ix))
            .label(label)
            .xsmall()
            .on_click(move |_, _, cx| {
                session.update(cx, |s, cx| s.request_setup_action(action, cx));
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
    card(&theme, latest && row.status != SetupStatus::Done, cx)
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
                        .child(div().text_xs().text_color(muted).child(subtitle(&row))),
                )
                .children(actions),
        )
        .child(
            h_flex()
                .gap_1()
                .text_xs()
                .text_color(muted)
                .child(Icon::new(Lucide::SquareTerminal).xsmall())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family(theme.mono_font_family.clone())
                        .child(one_line(&row.command, 160)),
                ),
        )
        .when(!shown.is_empty(), |c| {
            c.child(mono_block(
                SharedString::from(format!("setup-output-{sid}-{ix}")),
                shown.to_string(),
                cx,
            ))
        })
        .when(hidden > 0 || expanded, |c| {
            c.child(
                div()
                    .id(SharedString::from(format!("setup-expand-{sid}-{ix}")))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn tail_keeps_last_lines() {
        assert_eq!(tail("a\nb\nc\n", 2), ("b\nc", 1));
        assert_eq!(tail("a\nb", 5), ("a\nb", 0));
        assert_eq!(tail("", 3), ("", 0));
    }
}
