//! Copying selected conversation and Markdown text as both Markdown and HTML,
//! so tables and formatting survive pasting into documents. GPUI's clipboard
//! holds only plain text, so the HTML goes through `arboard`.

#[cfg(not(test))]
use gpui_kit::Global;
use gpui_kit::base::{TextSelection, TextViewState};
use gpui_kit::{App, ClipboardItem, Entity, Window};

use crate::markdown::plain_text_markdown;

/// Copies the window's text selection as Markdown with an HTML rendering of
/// it; false when nothing is selected.
///
/// `verbatim` are the views showing text exactly as typed (through
/// [`plain_text_markdown`]), in document order: their text is copied as is,
/// and escaped for the HTML.
pub fn copy_selection(
    verbatim: &[Entity<TextViewState>],
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let Some((plain, html)) = selection_flavors(verbatim, window, cx) else {
        return false;
    };
    write(plain, html, cx);
    true
}

/// The selection as Markdown and as HTML, or `None` when nothing is selected.
pub fn selection_flavors(
    verbatim: &[Entity<TextViewState>],
    window: &mut Window,
    cx: &mut App,
) -> Option<(String, String)> {
    let plain = TextSelection::selected_text(window, cx).trim().to_string();
    if plain.is_empty() {
        return None;
    }
    // Rendered as Markdown, verbatim text would lose its line breaks and turn
    // its punctuation into markup. The selection is copied in document order,
    // so each view's part is found after the one before it. Blank lines keep
    // it a paragraph of its own.
    let mut source = plain.clone();
    let mut from = 0;
    for view in verbatim {
        let text = view.read(cx).selected_text();
        let text = text.trim();
        let Some(at) = (!text.is_empty())
            .then(|| source[from..].find(text))
            .flatten()
        else {
            continue;
        };
        let at = from + at;
        let escaped = format!("\n\n{}\n\n", plain_text_markdown(text));
        source.replace_range(at..at + text.len(), &escaped);
        from = at + escaped.len();
    }
    Some((plain, markdown_html(&source)))
}

/// `markdown` as an HTML fragment, its tables bordered.
pub fn markdown_html(markdown: &str) -> String {
    let body = markdown::to_html_with_options(markdown, &markdown::Options::gfm())
        .unwrap_or_else(|_| format!("<pre>{}</pre>", escape(markdown)));
    // Most editors drop a table's lines unless the cells draw them.
    let cell = r#" style="border:1px solid #ccc;padding:4px 8px""#;
    let body = body
        .replace("<table>", r#"<table style="border-collapse:collapse">"#)
        // Aligned cells (`<th align=…>`) first, or the styled ones match too.
        .replace("<th ", &format!("<th{cell} "))
        .replace("<th>", &format!("<th{cell}>"))
        .replace("<td ", &format!("<td{cell} "))
        .replace("<td>", &format!("<td{cell}>"));
    // Without a charset Linux apps read the HTML as Latin-1.
    format!(r#"<meta charset="utf-8">{body}"#)
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The system clipboard, kept for the app's life: on X11 the copied text is
/// served from it until something else is copied.
/// Tests leave the system clipboard alone.
#[cfg(not(test))]
#[derive(Default)]
struct RichClipboard(Option<arboard::Clipboard>);

#[cfg(not(test))]
impl Global for RichClipboard {}

/// Puts `plain` and `html` on the clipboard, or only `plain` where the HTML
/// can't go.
fn write(plain: String, html: String, cx: &mut App) {
    #[cfg(not(test))]
    {
        let clipboard = &mut cx.default_global::<RichClipboard>().0;
        if clipboard.is_none() {
            *clipboard = arboard::Clipboard::new()
                .inspect_err(|e| tracing::warn!("clipboard unavailable for HTML: {e}"))
                .ok();
        }
        if let Some(clipboard) = clipboard {
            match clipboard.set_html(&html, Some(&plain)) {
                Ok(()) => return,
                Err(e) => tracing::warn!("couldn't copy as HTML: {e}"),
            }
        }
    }
    let _ = html;
    cx.write_to_clipboard(ClipboardItem::new_string(plain));
}

#[cfg(test)]
mod tests {
    use super::markdown_html;

    #[test]
    fn tables_and_formatting_become_html() {
        let html = markdown_html("| a | b |\n|---|:-:|\n| **1** | 2 |");
        assert!(html.starts_with(r#"<meta charset="utf-8">"#), "{html}");
        assert!(
            html.contains(r#"<table style="border-collapse:collapse">"#),
            "{html}"
        );
        assert!(html.contains("<thead>"), "{html}");
        assert!(
            html.contains(r#"<th style="border:1px solid #ccc;padding:4px 8px">a</th>"#),
            "{html}"
        );
        assert!(
            html.contains(
                r#"<td style="border:1px solid #ccc;padding:4px 8px" align="center">2</td>"#
            ),
            "{html}"
        );
        assert!(html.contains("<strong>1</strong>"), "{html}");
    }

    #[test]
    fn raw_html_is_escaped() {
        assert!(markdown_html("<script>x</script>").contains("&lt;script&gt;"));
    }

    #[test]
    fn verbatim_line_breaks_are_kept() {
        let html = markdown_html(&super::plain_text_markdown("x * y\nz"));
        assert!(html.contains("x * y<br"), "{html}");
    }
}
