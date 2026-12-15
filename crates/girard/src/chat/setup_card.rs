//! The card shared by a ticket worktree's setup and a session's container
//! being prepared: a heading with a status icon and its buttons, an optional
//! command line, and the output as it comes, folded to its last lines.

use chrono::{DateTime, Utc};
use gpui_kit::assets::IconName as Lucide;

use super::*;

/// Output lines shown until the card is expanded.
const COLLAPSED_LINES: usize = 12;

pub(super) struct SetupCard<'a> {
    pub session: &'a Entity<Session>,
    pub ix: usize,
    /// Starts the element ids: `{kind}-output-…` and `{kind}-expand-…`.
    pub kind: &'static str,
    /// The status icon; a spinner while it runs.
    pub icon: Option<Icon>,
    pub title: String,
    pub subtitle: String,
    pub actions: Vec<AnyElement>,
    /// Whether the card is drawn as waiting on the user.
    pub waiting: bool,
    pub command: Option<&'a str>,
    pub output: &'a str,
    pub expanded: bool,
}

/// When a run started, as `HH:MM`, and how long it took if it finished.
pub(super) fn times(
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
) -> (String, Option<String>) {
    let since = started_at
        .with_timezone(&chrono::Local)
        .format("%H:%M")
        .to_string();
    let took = finished_at
        .map(|finished| format_elapsed((finished - started_at).to_std().unwrap_or_default()));
    (since, took)
}

/// A small button on card `ix` that acts on its session.
pub(super) fn action_button(
    session: &Entity<Session>,
    ix: usize,
    id: &'static str,
    label: &'static str,
    act: impl Fn(&mut Session, &mut Context<Session>) + 'static,
) -> gpui_kit::component::button::Button {
    let session = session.clone();
    crate::design::compact_button((id, ix))
        .label(label)
        .xsmall()
        .on_click(move |_, _, cx| session.update(cx, |s, cx| act(s, cx)))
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

impl SetupCard<'_> {
    pub(super) fn render(self, cx: &App) -> AnyElement {
        let Self {
            session, ix, kind, ..
        } = self;
        let sid = session.read(cx).record.id.clone();
        let theme = cx.theme().clone();
        let brand = design::brand(cx);
        let muted = theme.muted_foreground;
        let expanded = self.expanded;
        let lines = if expanded {
            usize::MAX
        } else {
            COLLAPSED_LINES
        };
        let (shown, hidden) = tail(self.output, lines);
        let toggle = {
            let session = session.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
            }
        };
        card(&theme, self.waiting, cx)
            .text_sm()
            .child(
                h_flex()
                    .gap_2()
                    .child(design::tile(
                        brand.accent_soft,
                        match self.icon {
                            Some(icon) => icon.xsmall().into_any_element(),
                            None => Spinner::new().xsmall().into_any_element(),
                        },
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_semibold().child(self.title))
                            .child(div().text_xs().text_color(muted).child(self.subtitle)),
                    )
                    .children(self.actions),
            )
            .when_some(self.command, |c, command| {
                c.child(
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
                                .child(one_line(command, 160)),
                        ),
                )
            })
            .when(!shown.is_empty(), |c| {
                c.child(mono_block(
                    SharedString::from(format!("{kind}-output-{sid}-{ix}")),
                    shown.to_string(),
                    cx,
                ))
            })
            .when(hidden > 0 || expanded, |c| {
                c.child(
                    div()
                        .id(SharedString::from(format!("{kind}-expand-{sid}-{ix}")))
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
