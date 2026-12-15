//! A card's git line: how its branch compares with the target.

use super::*;

/// How a part of a card's git line is coloured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Muted,
    Added,
    Removed,
    Warning,
}

/// The card's git line, `↑3 ↓5 · +120 −40 · 2 uncommitted · Conflicts with
/// main`, as parts with their tones; what is zero is left out.
pub(super) fn git_parts(git: &crate::kanban::GitStatus) -> Vec<(String, Tone)> {
    let mut groups: Vec<Vec<(String, Tone)>> = Vec::new();
    let mut group = |parts: Vec<Option<(String, Tone)>>| {
        let parts: Vec<_> = parts.into_iter().flatten().collect();
        if !parts.is_empty() {
            groups.push(parts);
        }
    };
    group(vec![
        (git.ahead > 0).then(|| (format!("↑{}", git.ahead), Tone::Muted)),
        (git.behind > 0).then(|| (format!("↓{}", git.behind), Tone::Muted)),
    ]);
    group(vec![
        (git.added > 0).then(|| (format!("+{}", git.added), Tone::Added)),
        (git.removed > 0).then(|| (format!("\u{2212}{}", git.removed), Tone::Removed)),
    ]);
    group(vec![(git.uncommitted > 0).then(|| {
        (format!("{} uncommitted", git.uncommitted), Tone::Muted)
    })]);
    group(vec![git.conflicts.as_ref().filter(|c| !c.is_empty()).map(
        |_| (format!("Conflicts with {}", git.target), Tone::Warning),
    )]);
    let mut parts = Vec::new();
    for (index, group) in groups.into_iter().enumerate() {
        if index > 0 {
            parts.push(("·".to_string(), Tone::Muted));
        }
        parts.extend(group);
    }
    parts
}

/// What the card's git line counts, in words.
pub(super) fn git_tooltip(git: &crate::kanban::GitStatus) -> String {
    let fetched = if git.fetched { ", as last fetched" } else { "" };
    let mut lines = vec![format!("Compared with {}{fetched}", git.target)];
    if git.ahead > 0 {
        let commits = crate::text::count(git.ahead, "commit", "commits");
        lines.push(format!("↑ {commits} to merge"));
    }
    if git.behind > 0 {
        let commits = crate::text::count(git.behind, "commit", "commits");
        lines.push(format!("↓ {commits} on {} not merged in yet", git.target));
    }
    if git.added > 0 || git.removed > 0 {
        lines.push(format!(
            "+{} \u{2212}{} lines since the branch started, uncommitted edits included",
            git.added, git.removed
        ));
    }
    if git.uncommitted > 0 {
        let files = crate::text::count(git.uncommitted, "file", "files");
        lines.push(format!("{files} not committed"));
    }
    match &git.conflicts {
        Some(files) if !files.is_empty() => lines.push(format!(
            "Merging {} in would conflict in {}",
            git.target,
            files.join(", ")
        )),
        Some(_) => {}
        None => lines.push("Whether merging would conflict is unknown".into()),
    }
    lines.join("\n")
}

/// The card's git line with its tooltip; `None` when there is nothing to
/// say.
pub(super) fn git_row(
    card_id: &str,
    git: &crate::kanban::GitStatus,
    cx: &App,
) -> Option<Stateful<Div>> {
    let parts = git_parts(git);
    if parts.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let tooltip = git_tooltip(git);
    Some(
        h_flex()
            .id(SharedString::from(format!("ticket-git-{card_id}")))
            .flex_wrap()
            .gap_x_1()
            .min_w_0()
            .text_xs()
            .text_color(theme.muted_foreground)
            .children(parts.into_iter().map(|(text, tone)| {
                let color = match tone {
                    Tone::Muted => theme.muted_foreground,
                    Tone::Added => theme.success,
                    Tone::Removed => theme.danger,
                    Tone::Warning => theme.warning,
                };
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .whitespace_nowrap()
                    .text_color(color)
                    .when(tone == Tone::Warning, |d| {
                        d.child(
                            Icon::new(gpui_kit::assets::IconName::TriangleAlert)
                                .xsmall()
                                .text_color(color),
                        )
                    })
                    .child(text)
            }))
            .tooltip(design::multiline_tooltip(tooltip)),
    )
}
