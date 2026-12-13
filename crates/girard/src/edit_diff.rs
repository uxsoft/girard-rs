//! What an agent's edit changes, read from its tool call: the diff on a
//! permission card and in an opened edit row.

use std::path::{Path, PathBuf};

use gpui_kit::component::highlighter::HighlightTheme;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use similar::{ChangeTag, TextDiff};

use crate::canvas::diff::{self, DiffLine, FileDiff, FileStatus, Hunk, LineKind};
use crate::canvas::diff_viewer::{StyledLine, style_lines};

/// Lines of a file's change shown until the rest is asked for.
pub const SHOWN_LINES: usize = 40;
/// Lines shown then, beyond which only the Diff tab has them all.
pub const ALL_LINES: usize = 2_000;
/// Unchanged lines kept around a change.
const CONTEXT: usize = 3;
/// Largest file read to place an edit in, in bytes.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Largest patch kept with a tool call, in bytes.
const MAX_PATCH_BYTES: usize = 256 * 1024;

/// What an edit's input leaves out, read from the file before the edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditBase {
    /// The line each replaced text starts at, from 1; 0 where it isn't known.
    Lines(Vec<u32>),
    /// The hunks of a whole file written over another.
    Patch(String),
}

/// One replacement in a file: the old text and the new.
type Replacement<'a> = (&'a str, &'a str);

/// How a call's input describes one file's change.
enum Change<'a> {
    Replace(Vec<Replacement<'a>>),
    /// The whole new file.
    Write(&'a str),
    /// The whole file deleted.
    Remove(&'a str),
    /// Unified hunks.
    Patch(&'a str),
}

/// Whether `name` is a tool that edits files by their text.
fn is_edit(name: &str) -> bool {
    matches!(name, "Edit" | "MultiEdit" | "Write")
}

fn text<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| input[*key].as_str())
}

/// The files `input` changes, as each harness describes them.
fn changes<'a>(name: &str, input: &'a Value) -> Vec<(&'a str, Change<'a>)> {
    if !is_edit(name) {
        return Vec::new();
    }
    // Codex and Copilot: several files at once.
    if let Some(list) = input["changes"].as_array().filter(|l| !l.is_empty()) {
        return list
            .iter()
            .filter_map(|change| {
                let path = change["path"].as_str()?;
                if let Some(new) = change["new_text"].as_str() {
                    let change = match change["old_text"].as_str() {
                        Some(old) => Change::Replace(vec![(old, new)]),
                        None => Change::Write(new),
                    };
                    return Some((path, change));
                }
                let diff = change["diff"].as_str()?;
                let kind = change["kind"]["type"]
                    .as_str()
                    .or_else(|| change["kind"].as_str());
                let has_hunks = diff.lines().any(|line| line.starts_with("@@ -"));
                Some((
                    path,
                    match kind {
                        Some("add") if !has_hunks => Change::Write(diff),
                        Some("delete") if !has_hunks => Change::Remove(diff),
                        _ => Change::Patch(diff),
                    },
                ))
            })
            .collect();
    }
    let Some(path) = text(input, &["file_path", "path"]) else {
        return Vec::new();
    };
    let replacement = |edit: &'a Value| {
        Some((
            text(edit, &["old_string", "old_str"])?,
            text(edit, &["new_string", "new_str"]).unwrap_or_default(),
        ))
    };
    let change = if let Some(edits) = input["edits"].as_array() {
        Change::Replace(edits.iter().filter_map(replacement).collect())
    } else if let Some(replaced) = replacement(input) {
        Change::Replace(vec![replaced])
    } else if let Some(content) = text(input, &["content", "file_text"]) {
        Change::Write(content)
    } else {
        return Vec::new();
    };
    vec![(path, change)]
}

/// Reads what `input` needs from the files in `cwd` before the tool changes
/// them. Blocks on the disk.
pub fn read_base(name: &str, input: &Value, cwd: &Path) -> Option<EditBase> {
    let read = |path: &str| {
        let path = cwd.join(path);
        let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= MAX_FILE_BYTES);
        small.then(|| std::fs::read_to_string(&path).ok()).flatten()
    };
    let changes = changes(name, input);
    if let [(path, Change::Write(new))] = changes[..] {
        let old = read(path)?;
        if old == new {
            return None;
        }
        let (old, new) = (with_newline(&old), with_newline(new));
        let patch = TextDiff::from_lines(&old, &new)
            .unified_diff()
            .context_radius(CONTEXT)
            .to_string();
        return (patch.len() <= MAX_PATCH_BYTES).then_some(EditBase::Patch(patch));
    }
    let lines: Vec<u32> = changes
        .iter()
        .filter_map(|(path, change)| match change {
            Change::Replace(edits) => Some((path, edits)),
            _ => None,
        })
        .flat_map(|(path, edits)| {
            let file = read(path);
            edits
                .iter()
                .map(|(old, new)| {
                    // Already made, when the harness was quicker.
                    let at = file.as_ref().and_then(|file| {
                        [old, new]
                            .into_iter()
                            .filter(|text| !text.is_empty())
                            .find_map(|text| file.find(*text).map(|at| &file[..at]))
                    });
                    at.map_or(0, |before| before.matches('\n').count() as u32 + 1)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    lines
        .iter()
        .any(|line| *line > 0)
        .then_some(EditBase::Lines(lines))
}

fn with_newline(text: &str) -> String {
    match text {
        "" => String::new(),
        _ if text.ends_with('\n') => text.to_string(),
        _ => format!("{text}\n"),
    }
}

/// The hunks turning `old` into `new`, numbered from `line` (0: unknown) in
/// the old file and `line + shift` in the new one.
fn hunks_between(old: &str, new: &str, line: u32, shift: i64) -> Vec<Hunk> {
    let (old, new) = (with_newline(old), with_newline(new));
    let diff = TextDiff::from_lines(&old, &new);
    diff.grouped_ops(CONTEXT)
        .iter()
        .map(|ops| {
            let lines: Vec<DiffLine> = ops
                .iter()
                .flat_map(|op| diff.iter_changes(op))
                .map(|change| {
                    let number = |index: Option<usize>, shift: i64| {
                        (line > 0)
                            .then_some(index)
                            .flatten()
                            .map(|ix| (i64::from(line) + ix as i64 + shift).max(1) as u32)
                    };
                    DiffLine {
                        kind: match change.tag() {
                            ChangeTag::Equal => LineKind::Context,
                            ChangeTag::Delete => LineKind::Removed,
                            ChangeTag::Insert => LineKind::Added,
                        },
                        old: number(change.old_index(), 0),
                        new: number(change.new_index(), shift),
                        text: change.value().trim_end_matches(['\n', '\r']).to_string(),
                    }
                })
                .collect();
            Hunk {
                header: String::new(),
                lines,
            }
        })
        .collect()
}

/// The hunks of a patch without file headers, or of bare `+`/`-` lines.
fn parsed_hunks(patch: &str) -> Vec<Hunk> {
    let parsed = diff::parse(&format!("diff --git a/x b/x\n{patch}"))
        .into_iter()
        .flat_map(|file| file.hunks)
        .filter(|hunk| !hunk.lines.is_empty())
        .collect::<Vec<_>>();
    if !parsed.is_empty() {
        return parsed;
    }
    let lines: Vec<DiffLine> = patch
        .lines()
        .filter(|line| !line.starts_with("@@"))
        .map(|line| {
            let (kind, text) = match line.as_bytes().first() {
                Some(b'+') => (LineKind::Added, &line[1..]),
                Some(b'-') => (LineKind::Removed, &line[1..]),
                Some(b' ') => (LineKind::Context, &line[1..]),
                _ => (LineKind::Context, line),
            };
            DiffLine {
                kind,
                old: None,
                new: None,
                text: text.to_string(),
            }
        })
        .collect();
    if lines.is_empty() {
        return Vec::new();
    }
    vec![Hunk {
        header: String::new(),
        lines,
    }]
}

/// The files the call of tool `name` with `input` changes, each with its
/// lines. Empty when it isn't an edit or says nothing of its change.
pub fn files(name: &str, input: &Value, base: Option<&EditBase>) -> Vec<FileDiff> {
    let mut starts = match base {
        Some(EditBase::Lines(lines)) => lines.iter().copied(),
        _ => [].iter().copied(),
    };
    changes(name, input)
        .into_iter()
        .map(|(path, change)| {
            let mut file = FileDiff::new(path.to_string(), FileStatus::Modified);
            file.hunks = match change {
                Change::Replace(edits) => {
                    let mut hunks = Vec::new();
                    // Earlier edits move later ones down by what they added.
                    let mut shifts: Vec<(u32, i64)> = Vec::new();
                    for (old, new) in edits {
                        let line = starts.next().unwrap_or(0);
                        let shift = shifts
                            .iter()
                            .filter(|(at, _)| *at < line)
                            .map(|(_, by)| by)
                            .sum();
                        let count = |text: &str| with_newline(text).lines().count() as i64;
                        shifts.push((line, count(new) - count(old)));
                        hunks.extend(hunks_between(old, new, line, shift));
                    }
                    hunks
                }
                Change::Write(new) => match base {
                    Some(EditBase::Patch(patch)) => parsed_hunks(patch),
                    _ => {
                        file.status = FileStatus::Added;
                        hunks_between("", new, 1, 0)
                    }
                },
                Change::Remove(old) => {
                    file.status = FileStatus::Deleted;
                    hunks_between(old, "", 1, 0)
                }
                Change::Patch(patch) => parsed_hunks(patch),
            };
            for line in file.hunks.iter().flat_map(|hunk| &hunk.lines) {
                match line.kind {
                    LineKind::Added => file.additions += 1,
                    LineKind::Removed => file.deletions += 1,
                    LineKind::Context | LineKind::NoNewline => {}
                }
            }
            file
        })
        .collect()
}

/// The paths of [`files`], without working out their lines.
pub fn paths<'a>(name: &str, input: &'a Value) -> Vec<&'a str> {
    changes(name, input)
        .into_iter()
        .map(|(path, _)| path)
        .collect()
}

/// `file` with at most `limit` lines, and how many that leaves out.
fn cut(mut file: FileDiff, limit: usize) -> (FileDiff, usize) {
    let total = file.line_count();
    let mut left = limit;
    for hunk in &mut file.hunks {
        hunk.lines.truncate(left);
        left -= hunk.lines.len();
    }
    file.hunks.retain(|hunk| !hunk.lines.is_empty());
    let hidden = total - file.line_count();
    (file, hidden)
}

/// The text an edit's preview shows, as conversation search reads it: each
/// file's path, then its lines.
pub fn shown_text(name: &str, input: &Value, base: Option<&EditBase>) -> Option<String> {
    let files = files(name, input, base);
    if files.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for file in files {
        let (file, _) = cut(file, SHOWN_LINES);
        out.push(file.path);
        out.extend(file.hunks.into_iter().flat_map(|h| h.lines).map(|l| l.text));
    }
    Some(out.join("\n"))
}

/// A file's change, ready to draw.
pub struct FilePreview {
    pub diff: FileDiff,
    /// The drawn form of each line of each hunk.
    pub lines: Vec<Vec<StyledLine>>,
    /// Lines left out of `diff`.
    pub hidden: usize,
}

/// Reads and highlights what the call changes, at most `limit` lines a file.
pub fn preview(
    name: &str,
    input: &Value,
    base: Option<&EditBase>,
    limit: impl Fn(usize) -> usize,
    theme: &HighlightTheme,
) -> Vec<FilePreview> {
    files(name, input, base)
        .into_iter()
        .enumerate()
        .map(|(ix, file)| {
            let (diff, hidden) = cut(file, limit(ix));
            let lines = style_lines(&diff, theme);
            FilePreview {
                diff,
                lines,
                hidden,
            }
        })
        .collect()
}

/// `path` as shown: relative to `cwd` when it's inside.
pub fn display_path<'a>(path: &'a str, cwd: &Path) -> &'a str {
    Path::new(path)
        .strip_prefix(cwd)
        .ok()
        .and_then(Path::to_str)
        .filter(|rest| !rest.is_empty())
        .unwrap_or(path)
}

/// The file `path` names for a tool running in `cwd`.
pub fn full_path(path: &str, cwd: &Path) -> PathBuf {
    cwd.join(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    /// Each line as `old new sign text`.
    fn lines(file: &FileDiff) -> Vec<String> {
        let n = |n: Option<u32>| n.map_or("_".into(), |n| n.to_string());
        file.hunks
            .iter()
            .flat_map(|h| &h.lines)
            .map(|l| {
                let sign = match l.kind {
                    LineKind::Added => "+",
                    LineKind::Removed => "-",
                    _ => " ",
                };
                format!("{} {} {sign}{}", n(l.old), n(l.new), l.text)
            })
            .collect()
    }

    #[test]
    fn an_edit_is_numbered_from_its_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.rs"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
        let edit = json!({"file_path": dir.path().join("a.rs"),
            "old_string": "two\nthree", "new_string": "two\n3\nmore"});
        let base = read_base("Edit", &edit, dir.path());
        assert_eq!(base, Some(EditBase::Lines(vec![2])));
        let files = files("Edit", &edit, base.as_ref());
        assert_eq!(
            lines(&files[0]),
            ["2 2  two", "3 _ -three", "_ 3 +3", "_ 4 +more"]
        );
        assert_eq!((files[0].additions, files[0].deletions), (2, 1));
        // Without the file, the change still shows.
        let files = super::files("Edit", &edit, None);
        assert_eq!(lines(&files[0])[1], "_ _ -three");
    }

    #[test]
    fn later_edits_move_by_what_earlier_ones_added() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "a\nb\nc\nd\n").unwrap();
        let edits = json!({"file_path": "a", "edits": [
            {"old_string": "a", "new_string": "a\na2"},
            {"old_string": "d", "new_string": "D"},
        ]});
        let base = read_base("MultiEdit", &edits, dir.path());
        let files = files("MultiEdit", &edits, base.as_ref());
        assert_eq!(lines(&files[0]), ["1 1  a", "_ 2 +a2", "4 _ -d", "_ 5 +D"]);
    }

    #[test]
    fn a_rewrite_shows_only_what_changed() {
        let dir = tempfile::tempdir().unwrap();
        let old: String = (1..=20).map(|n| format!("{n}\n")).collect();
        std::fs::write(dir.path().join("n.txt"), &old).unwrap();
        let write = json!({"file_path": "n.txt", "content": old.replace("10\n", "ten\n")});
        let base = read_base("Write", &write, dir.path());
        let changed = files("Write", &write, base.as_ref());
        assert_eq!((changed[0].additions, changed[0].deletions), (1, 1));
        assert_eq!(lines(&changed[0])[3], "10 _ -10");
        // A new file is all new.
        let write = json!({"file_path": "new.txt", "content": "x\ny"});
        assert_eq!(read_base("Write", &write, dir.path()), None);
        let files = files("Write", &write, None);
        assert_eq!(files[0].status, FileStatus::Added);
        assert_eq!(lines(&files[0]), ["_ 1 +x", "_ 2 +y"]);
    }

    #[test]
    fn reads_what_codex_and_copilot_send() {
        let codex = json!({"file_path": "a.rs, b.rs, c.rs", "changes": [
            {"path": "a.rs", "kind": {"type": "update", "move_path": null},
             "diff": "@@ -7,2 +7,2 @@\n fn a() {\n-    old();\n+    new();\n"},
            {"path": "b.rs", "kind": {"type": "add"}, "diff": "-- not a removal\n+ nor this\n"},
            {"path": "c.rs", "kind": {"type": "delete"}, "diff": "gone\n"},
        ]});
        let changed = files("Edit", &codex, None);
        assert_eq!(
            lines(&changed[0]),
            ["7 7  fn a() {", "8 _ -    old();", "_ 8 +    new();"]
        );
        assert_eq!(
            lines(&changed[1]),
            ["_ 1 +-- not a removal", "_ 2 ++ nor this"]
        );
        assert_eq!(changed[2].status, FileStatus::Deleted);
        assert_eq!(lines(&changed[2]), ["1 _ -gone"]);

        let copilot = json!({"file_path": "/w/a", "changes": [
            {"path": "/w/a", "old_text": "x\ny", "new_text": "x\nz"}]});
        assert_eq!(
            lines(&files("Edit", &copilot, None)[0]),
            ["_ _  x", "_ _ -y", "_ _ +z"]
        );
        let raw = json!({"path": "/w/a", "old_str": "y", "new_str": "z"});
        assert_eq!(paths("Edit", &raw), ["/w/a"]);
        assert_eq!(files("Edit", &raw, None)[0].additions, 1);
    }

    #[test]
    fn other_calls_have_no_preview() {
        assert!(files("Bash", &json!({"command": "ls"}), None).is_empty());
        assert!(files("Edit", &json!({"file_path": "a"}), None).is_empty());
        assert_eq!(shown_text("Read", &json!({"file_path": "a"}), None), None);
    }

    #[test]
    fn search_reads_the_lines_shown() {
        let content: String = (1..=50).map(|n| format!("line {n}\n")).collect();
        let write = json!({"file_path": "/w/a.txt", "content": content});
        let text = shown_text("Write", &write, None).unwrap();
        assert!(text.starts_with("/w/a.txt\nline 1\n"));
        assert!(text.ends_with("line 40"));
    }

    #[test]
    fn paths_show_below_the_folder() {
        let cwd = Path::new("/w");
        assert_eq!(display_path("/w/src/a.rs", cwd), "src/a.rs");
        assert_eq!(display_path("/other/a.rs", cwd), "/other/a.rs");
        assert_eq!(display_path("src/a.rs", cwd), "src/a.rs");
    }
}
