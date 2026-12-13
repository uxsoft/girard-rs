//! The files a turn changed, as chips above its footer.

use crate::design::px;
use chrono::{DateTime, Local, Utc};

use super::*;
use crate::session::SessionEvent;
use crate::store::TurnFile;

/// Chips shown until "+n more" is clicked.
const SHOWN: usize = 5;

pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    files: &[TurnFile],
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let all = session.read(cx).expanded.contains(&ix);
    let shown = match all || files.len() <= SHOWN + 1 {
        true => files.len(),
        false => SHOWN,
    };
    let chip = |id: SharedString| {
        h_flex()
            .id(id)
            .flex_shrink_0()
            .h(px(24.))
            .max_w_full()
            .px_2()
            .gap_1p5()
            .rounded(px(6.))
            .bg(theme.muted)
            .text_xs()
            .cursor_pointer()
            .hover(|s| s.bg(theme.secondary_hover))
    };
    let count = |n: usize, sign: &str, color: Hsla| {
        div()
            .flex_shrink_0()
            .text_color(color)
            .child(format!("{sign}{n}"))
    };
    h_flex()
        .w_full()
        .flex_wrap()
        .gap_1p5()
        .children(files[..shown].iter().enumerate().map(|(n, file)| {
            let session = session.clone();
            let path = session.read(cx).edited_file(&file.path);
            let tooltip = SharedString::from(file.path.clone());
            chip(format!("turn-file-{ix}-{n}").into())
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(theme.mono_font_family.clone())
                        .child(name(file, files)),
                )
                .child(count(file.additions, "+", theme.success))
                .child(count(file.deletions, "−", theme.danger))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
                })
                .on_click(move |_, _, cx| {
                    session.update(cx, |_, cx| {
                        cx.emit(SessionEvent::OpenChange { path: path.clone() })
                    });
                })
        }))
        .when(shown < files.len(), |row| {
            let session = session.clone();
            row.child(
                chip(format!("turn-files-more-{ix}").into())
                    .text_color(theme.muted_foreground)
                    .child(format!("+{} more", files.len() - shown))
                    .on_click(move |_, _, cx| {
                        session.update(cx, |s, cx| s.toggle_expanded(ix, cx));
                    }),
            )
        })
        .into_any_element()
}

/// `file`'s name, with its folder when another of `files` has the same.
fn name(file: &TurnFile, files: &[TurnFile]) -> String {
    let last = |path: &str, n: usize| {
        let parts: Vec<&str> = path.rsplit(['/', '\\']).take(n).collect();
        parts.into_iter().rev().collect::<Vec<_>>().join("/")
    };
    let name = last(&file.path, 1);
    let same = files.iter().filter(|f| last(&f.path, 1) == name).count();
    if same > 1 { last(&file.path, 2) } else { name }
}

/// When a turn ended: the time, with the day unless it was today.
pub(super) fn finished(at: DateTime<Utc>, now: DateTime<Local>) -> String {
    let at = at.with_timezone(&now.timezone());
    if at.date_naive() == now.date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%b %-d, %H:%M").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone as _;
    use std::prelude::v1::test;

    #[test]
    fn names_tell_files_apart() {
        let file = |path: &str| TurnFile {
            path: path.into(),
            ..Default::default()
        };
        let files = [file("a/mod.rs"), file("b/mod.rs"), file("src/b/lib.rs")];
        let names: Vec<_> = files.iter().map(|f| name(f, &files)).collect();
        assert_eq!(names, ["a/mod.rs", "b/mod.rs", "lib.rs"]);
    }

    #[test]
    fn older_turns_say_their_day() {
        let at = |day, hour| Local.with_ymd_and_hms(2026, 12, day, hour, 5, 0).unwrap();
        assert_eq!(finished(at(13, 9).to_utc(), at(13, 23)), "09:05");
        assert_eq!(finished(at(2, 9).to_utc(), at(13, 23)), "Dec 2, 09:05");
    }
}
