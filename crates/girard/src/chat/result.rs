//! The line ending a turn: how long it took, its turns and tokens, and the
//! files it changed.

use super::*;
use crate::store::TurnFile;

pub(super) struct ResultRow {
    pub is_error: bool,
    pub duration_ms: u64,
    pub num_turns: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub at: Option<chrono::DateTime<chrono::Utc>>,
    pub files: Vec<TurnFile>,
}

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    row: ResultRow,
    cx: &mut App,
) -> AnyElement {
    let ResultRow {
        is_error,
        duration_ms,
        num_turns,
        input_tokens,
        output_tokens,
        at,
        files,
    } = row;
    let theme = cx.theme().clone();
    let footer = h_flex()
        .w_full()
        .gap_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            Icon::new(if is_error {
                IconName::CircleAlert
            } else {
                IconName::CircleCheck
            })
            .xsmall()
            .text_color(if is_error {
                theme.danger
            } else {
                theme.muted_foreground
            }),
        )
        .child(format!(
            "{:.1}s · {} · {} in · {} out{}",
            duration_ms as f64 / 1000.0,
            crate::text::count(num_turns as usize, "turn", "turns"),
            human_tokens(input_tokens),
            human_tokens(output_tokens),
            at.map(|at| format!(" · {}", turn_files::finished(at, chrono::Local::now())))
                .unwrap_or_default(),
        ));
    if files.is_empty() {
        return footer.into_any_element();
    }
    v_flex()
        .w_full()
        .gap_2p5()
        .child(turn_files::render(session, ix, &files, cx))
        .child(footer)
        .into_any_element()
}
