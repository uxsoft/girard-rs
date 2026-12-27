//! File names in prose: which text names a file, and the line it points at.

/// A file as someone wrote it: a whole path, or the end of one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRef {
    pub path: String,
    /// The line named after it, from 1.
    pub line: Option<u32>,
}

impl FileRef {
    /// The file inline code names, such as `session/events.rs:683`. It only
    /// has to look like one: whether it's there is found out when it's used.
    pub fn parse(text: &str) -> Option<Self> {
        let (path, line) = split_line(text);
        looks_like_file(path).then(|| Self {
            path: path.to_string(),
            line,
        })
    }

    /// The file a link leads to; its name may hold anything.
    pub fn parse_link(url: &str) -> Option<Self> {
        let decoded = |s: &str| {
            let decoded = percent_encoding::percent_decode_str(s).decode_utf8();
            decoded.map_or_else(|_| s.to_string(), |s| s.into_owned())
        };
        let url = match url.strip_prefix("file://") {
            Some(path) => path,
            None if crate::markdown::is_url(url) || url.starts_with('#') => return None,
            None => url,
        };
        let path = decoded(url);
        let (path, line) = split_line(&path);
        let name = path.rsplit(['/', '\\']).next()?;
        (!name.is_empty() && name != "." && name != "..").then(|| Self {
            path: path.to_string(),
            line,
        })
    }
}

/// Takes the line off the end of `text`: `:12`, `:12:5`, `:12-20`, `#L12`
/// or `#L12-L20`.
pub(crate) fn split_line(text: &str) -> (&str, Option<u32>) {
    let number = |s: &str| s.parse::<u32>().ok().filter(|n| *n > 0);
    if let Some((path, anchor)) = text.rsplit_once("#L") {
        let first = anchor.split(['-', 'C']).next().and_then(number);
        if let (Some(line), false) = (first, path.is_empty()) {
            return (path, Some(line));
        }
    }
    let mut path = text;
    let mut line = None;
    for _ in 0..2 {
        let Some((before, after)) = path.rsplit_once(':') else {
            break;
        };
        let (first, last) = after.split_once('-').unwrap_or((after, after));
        let (Some(first), Some(_), false) = (number(first), number(last), before.is_empty()) else {
            break;
        };
        path = before;
        line = Some(first);
    }
    (path, line)
}

/// Files without an extension that are named in prose.
const BARE_NAMES: &[&str] = &[
    "Dockerfile",
    "Containerfile",
    "Makefile",
    "Justfile",
    "Gemfile",
    "Rakefile",
    "Procfile",
    "LICENSE",
];

fn looks_like_file(path: &str) -> bool {
    let odd = |c: char| c.is_whitespace() || "<>|\"'*?{}$=;,&`!".contains(c);
    let nested = path.contains(['/', '\\']);
    if path.len() > 400
        || path.starts_with('-')
        || path.contains("://")
        || path.contains(odd)
        // Calls and indexing; but routes are named `app/[slug]/page.tsx`.
        || (!nested && path.contains(['(', ')', '[', ']']))
    {
        return false;
    }
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    match name.rsplit_once('.') {
        None => BARE_NAMES.contains(&name),
        Some((_, extension)) => {
            (1..=12).contains(&extension.len())
                && extension
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && extension.contains(|c: char| c.is_ascii_alphabetic())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(text: &str) -> Option<(String, Option<u32>)> {
        FileRef::parse(text).map(|f| (f.path, f.line))
    }

    #[test]
    fn inline_code_that_names_files() {
        for (text, path, line) in [
            ("session/events.rs:683", "session/events.rs", Some(683)),
            ("composer.rs", "composer.rs", None),
            ("src/a.rs:12:5", "src/a.rs", Some(12)),
            ("src/a.rs:12-20", "src/a.rs", Some(12)),
            ("src/a.rs#L7-L9", "src/a.rs", Some(7)),
            ("./a/b.tsx", "./a/b.tsx", None),
            ("/tmp/out.log", "/tmp/out.log", None),
            ("app/[slug]/page.tsx", "app/[slug]/page.tsx", None),
            (".gitignore", ".gitignore", None),
            ("docker/Dockerfile", "docker/Dockerfile", None),
            ("C:\\code\\a.rs:3", "C:\\code\\a.rs", Some(3)),
            ("@scope/pkg/index.js", "@scope/pkg/index.js", None),
        ] {
            assert_eq!(parsed(text), Some((path.to_string(), line)), "{text}");
        }
    }

    #[test]
    fn inline_code_that_does_not() {
        for text in [
            "cargo test",
            "self.queue()",
            "items[0].x",
            "v1.2.3",
            "0.5",
            "https://example.com/a.js",
            "--config=a.toml",
            "-a.rs",
            "src/session",
            "*.rs",
            "main",
            "...",
            "12:30",
            "",
        ] {
            assert_eq!(parsed(text), None, "{text}");
        }
    }

    #[test]
    fn links_to_files() {
        let link = |url: &str| FileRef::parse_link(url).map(|f| (f.path, f.line));
        assert_eq!(link("src/a.rs#L12"), Some(("src/a.rs".into(), Some(12))));
        assert_eq!(
            link("file:///tmp/my%20chart.txt:4"),
            Some(("/tmp/my chart.txt".into(), Some(4)))
        );
        assert_eq!(link("docs/LICENSE"), Some(("docs/LICENSE".into(), None)));
        assert_eq!(link("https://example.com/a.rs"), None);
        assert_eq!(link("mailto:me@example.com"), None);
        assert_eq!(link("#usage"), None);
        assert_eq!(link("docs/"), None);
    }
}
