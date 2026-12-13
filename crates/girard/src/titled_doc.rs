//! A title and body written as one Markdown document: a `# ` heading line,
//! then the body. Tickets and automations are written this way.

/// What a document is called in its errors: the heading (`title`, `name`)
/// and the body (`what the agent should do`), unless it may be empty.
pub struct Words {
    pub title: &'static str,
    pub body: Option<&'static str>,
}

/// The heading and body of `text`, or what's missing, in `words`.
pub fn split(text: &str, words: &Words) -> Result<(String, String), String> {
    let text = text.trim_start();
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let first = first.trim_end();
    let title = match first.strip_prefix('#') {
        Some(title) if title.is_empty() || title.starts_with(char::is_whitespace) => title.trim(),
        _ => return Err(format!("Start with a “# ” line for the {}.", words.title)),
    };
    if title.is_empty() {
        return Err(format!("Write the {} after the #.", words.title));
    }
    let body = rest.trim();
    if let Some(what) = words.body
        && body.is_empty()
    {
        return Err(format!("Write {what} under the {}.", words.title));
    }
    Ok((title.to_string(), body.to_string()))
}

/// The document [`split`] reads `title` and `body` back from; empty when
/// both are.
pub fn compose(title: &str, body: &str) -> String {
    let (title, body) = (title.trim(), body.trim());
    if title.is_empty() && body.is_empty() {
        return String::new();
    }
    format!("# {title}\n\n{body}")
}

/// What a new document starts as: the title marker, ready for the title.
pub const START: &str = "# ";

/// The document an editor opens with: [`compose`]d, or [`START`] for a new one.
pub fn initial(title: &str, body: &str) -> String {
    match compose(title, body) {
        doc if doc.is_empty() => START.to_string(),
        doc => doc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORDS: Words = Words {
        title: "title",
        body: Some("what the agent should do"),
    };

    #[test]
    fn the_first_heading_is_the_title() {
        assert_eq!(
            split("\n#  Fix the board \n\nMove cards with the keys.\n", &WORDS),
            Ok(("Fix the board".into(), "Move cards with the keys.".into()))
        );
        // A heading later in the body stays in it.
        assert_eq!(
            split("# Title\n\n## Steps\n1. Do it", &WORDS).unwrap().1,
            "## Steps\n1. Do it"
        );
        assert!(
            split("Fix the board\n\nMove cards", &WORDS)
                .unwrap_err()
                .contains("“# ”")
        );
        assert!(
            split("## Fix the board\n\nMove cards", &WORDS).is_err(),
            "not a title"
        );
        assert!(
            split("#\n\nMove cards", &WORDS)
                .unwrap_err()
                .contains("after the #")
        );
        assert!(
            split("# Fix the board", &WORDS)
                .unwrap_err()
                .contains("under the title")
        );
        assert!(split("", &WORDS).is_err());
        let optional = Words {
            title: "title",
            body: None,
        };
        assert_eq!(
            split("# Fix the board\n", &optional),
            Ok(("Fix the board".into(), String::new()))
        );
    }

    #[test]
    fn composed_documents_split_back() {
        let doc = compose(" Fix the board ", "Move cards.\n");
        assert_eq!(doc, "# Fix the board\n\nMove cards.");
        assert_eq!(
            split(&doc, &WORDS),
            Ok(("Fix the board".into(), "Move cards.".into()))
        );
        assert_eq!(compose("", " "), "");
    }

    #[test]
    fn new_documents_start_with_the_title_marker() {
        assert_eq!(initial("", " "), "# ");
        assert_eq!(initial("Fix", "Move"), "# Fix\n\nMove");
    }
}
