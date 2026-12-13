//! The change between two versions of a file, as a patch.

use std::time::Duration;

use similar::TextDiff;

/// Unchanged lines kept around a change.
pub const CONTEXT: usize = 3;

/// How long two versions are compared for the shortest patch; a longer one
/// is as right.
const COMPARE: Duration = Duration::from_millis(500);

/// The unified hunks turning `old` into `new`; empty when they are the same.
pub fn between(old: &str, new: &str) -> String {
    let (old, new) = (with_newline(old), with_newline(new));
    TextDiff::configure()
        .timeout(COMPARE)
        .diff_lines(&old, &new)
        .unified_diff()
        .context_radius(CONTEXT)
        .to_string()
}

/// `text` with its last line ended, unless it is empty.
pub fn with_newline(text: &str) -> String {
    match text {
        "" => String::new(),
        _ if text.ends_with('\n') => text.to_string(),
        _ => format!("{text}\n"),
    }
}
