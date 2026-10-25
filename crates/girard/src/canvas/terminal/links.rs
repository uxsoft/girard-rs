//! Links in terminal output: OSC 8 hyperlinks, and URLs found in the text.

use alacritty_terminal::Term;
use alacritty_terminal::grid::Dimensions as _;
use alacritty_terminal::index::{Boundary, Column, Direction, Point};
use alacritty_terminal::term::search::{Match, RegexIter, RegexSearch};

/// URLs as they appear in output; trailing punctuation is trimmed after.
const URL_PATTERN: &str = r#"(https?|file)://[^\s<>"'`{}|\\^]+"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub uri: String,
    /// The cells it covers.
    pub range: Match,
}

pub fn url_regex() -> RegexSearch {
    RegexSearch::new(URL_PATTERN).expect("the URL pattern compiles")
}

/// The link under `point`, if any.
pub fn link_at<T>(term: &Term<T>, point: Point, regex: &mut RegexSearch) -> Option<Link> {
    let grid = term.grid();
    if let Some(link) = grid[point].hyperlink() {
        let same = |column: usize| {
            grid[Point::new(point.line, Column(column))]
                .hyperlink()
                .as_ref()
                == Some(&link)
        };
        let mut start = point.column.0;
        while start > 0 && same(start - 1) {
            start -= 1;
        }
        let mut end = point.column.0;
        while end + 1 < term.columns() && same(end + 1) {
            end += 1;
        }
        return Some(Link {
            uri: link.uri().to_owned(),
            range: Point::new(point.line, Column(start))..=Point::new(point.line, Column(end)),
        });
    }

    let start = term.line_search_left(point);
    let end = term.line_search_right(point);
    let found =
        RegexIter::new(start, end, Direction::Right, term, regex).find(|m| m.contains(&point))?;
    let text = term.bounds_to_string(*found.start(), *found.end());
    let uri = trim_url(&text);
    let trimmed = text.chars().count() - uri.chars().count();
    let end = found.end().sub(term, Boundary::Grid, trimmed);
    (point <= end).then(|| Link {
        uri: uri.to_owned(),
        range: *found.start()..=end,
    })
}

/// Drops punctuation that ends the sentence rather than the URL; a closing
/// parenthesis stays when the URL opened one.
fn trim_url(url: &str) -> &str {
    let mut url = url.trim_end();
    loop {
        let Some(last) = url.chars().last() else {
            return url;
        };
        let unbalanced = last == ')' && url.matches('(').count() < url.matches(')').count();
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?') || unbalanced {
            url = &url[..url.len() - last.len_utf8()];
        } else {
            return url;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Line;
    use alacritty_terminal::term::{Config, test::TermSize};
    use alacritty_terminal::vte::ansi::Processor;

    fn term(output: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &TermSize::new(60, 4), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, output.as_bytes());
        term
    }

    fn at(column: usize) -> Point {
        Point::new(Line(0), Column(column))
    }

    #[::core::prelude::v1::test]
    fn finds_urls_in_text() {
        let term = term("see (https://example.com/a_(b)), ok");
        let mut regex = url_regex();
        let link = link_at(&term, at(10), &mut regex).unwrap();
        assert_eq!(link.uri, "https://example.com/a_(b)");
        assert_eq!(link.range, at(5)..=at(29));
        assert_eq!(link_at(&term, at(1), &mut regex), None);
        assert_eq!(link_at(&term, at(31), &mut regex), None);
    }

    #[::core::prelude::v1::test]
    fn finds_osc8_hyperlinks() {
        let term = term("go \x1b]8;;https://girard.dev/x\x1b\\here\x1b]8;;\x1b\\ now");
        let mut regex = url_regex();
        let link = link_at(&term, at(4), &mut regex).unwrap();
        assert_eq!(link.uri, "https://girard.dev/x");
        assert_eq!(link.range, at(3)..=at(6));
        assert_eq!(link_at(&term, at(8), &mut regex), None);
    }

    #[::core::prelude::v1::test]
    fn trims_sentence_punctuation() {
        assert_eq!(trim_url("https://a.b/c."), "https://a.b/c");
        assert_eq!(trim_url("https://a.b/c),"), "https://a.b/c");
        assert_eq!(trim_url("https://a.b/(c)"), "https://a.b/(c)");
    }
}
