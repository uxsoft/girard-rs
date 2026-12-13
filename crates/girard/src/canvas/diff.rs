//! The uncommitted changes of a git checkout: staged and unstaged edits
//! against HEAD, plus untracked files, read into files, hunks and lines.

use std::path::{Path, PathBuf};

use crate::git::git_stdout;

/// Largest untracked file whose lines are shown, in bytes.
const MAX_NEW_FILE_BYTES: u64 = 1024 * 1024;
/// How much of all untracked files together is read, in bytes.
const MAX_NEW_FILES_BYTES: u64 = 16 * 1024 * 1024;
/// What `git diff` compares against before the first commit.
pub const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    /// Unmerged: both sides changed it during a merge or rebase.
    Conflicted,
}

impl FileStatus {
    /// The one-letter badge `git status` uses.
    pub fn letter(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "U",
            Self::Conflicted => "!",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
    /// `\ No newline at end of file` after the line above.
    NoNewline,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiffLine {
    pub kind: LineKind,
    /// Line numbers in the old and the new file, where the line is in it.
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    /// `@@ -a,b +c,d @@ context`.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileDiff {
    /// Relative to the repository's root; the new path of a rename.
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub binary: bool,
    /// Why the lines aren't shown, other than the file being binary.
    pub note: Option<String>,
    pub hunks: Vec<Hunk>,
    pub additions: usize,
    pub deletions: usize,
}

impl FileDiff {
    pub fn new(path: String, status: FileStatus) -> Self {
        Self {
            path,
            old_path: None,
            status,
            binary: false,
            note: None,
            hunks: Vec::new(),
            additions: 0,
            deletions: 0,
        }
    }

    pub fn line_count(&self) -> usize {
        self.hunks.iter().map(|h| h.lines.len()).sum()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Changes {
    NotARepo,
    Failed(String),
    Files { root: PathBuf, files: Vec<FileDiff> },
}

/// The uncommitted changes of the checkout `dir` is in. Blocks on git.
#[cfg(test)]
pub fn load(dir: &Path) -> Changes {
    match root(dir, None) {
        Some(root) => load_scope(root, &Scope::default()),
        None => Changes::NotARepo,
    }
}

/// The root of the checkout `dir` is in, unless a previous load found it,
/// which spares a Git process on every poll.
pub fn root(dir: &Path, known: Option<PathBuf>) -> Option<PathBuf> {
    known.or_else(|| {
        let out = git_stdout(dir, &["rev-parse", "--show-toplevel"]).ok()?;
        let root = String::from_utf8_lossy(&out);
        Some(PathBuf::from(root.trim_end_matches(['\n', '\r'])))
    })
}

/// What a diff compares.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scope {
    /// The commit or tree before the changes; HEAD by default.
    pub from: Option<String>,
    /// The commit after them; the files as they are now by default.
    pub to: Option<String>,
}

/// The changes of `scope` in the checkout at `root`. Blocks on git.
pub fn load_scope(root: PathBuf, scope: &Scope) -> Changes {
    let from = match &scope.from {
        Some(from) => from,
        None if git_stdout(&root, &["rev-parse", "--verify", "-q", "HEAD"]).is_ok() => "HEAD",
        None => EMPTY_TREE,
    };
    let mut args = vec!["-c", "core.quotePath=false", "diff", from];
    args.extend(scope.to.as_deref());
    args.extend([
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-M",
        "--unified=3",
        "--",
    ]);
    let diff = git_stdout(&root, &args);
    let diff = match diff {
        Ok(out) => out,
        Err(e) => return Changes::Failed(e.to_string()),
    };
    if scope.to.is_some() {
        let files = parse(&String::from_utf8_lossy(&diff));
        return Changes::Files { root, files };
    }
    let untracked = match git_stdout(&root, &["ls-files", "--others", "--exclude-standard", "-z"]) {
        Ok(out) => out,
        Err(e) => return Changes::Failed(e.to_string()),
    };
    let mut files = parse(&String::from_utf8_lossy(&diff));
    let mut budget = MAX_NEW_FILES_BYTES;
    files.extend(
        untracked
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty() && !p.ends_with(b"/"))
            .map(|p| untracked_file(&root, String::from_utf8_lossy(p).into_owned(), &mut budget)),
    );
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Changes::Files { root, files }
}

/// An untracked file as one hunk adding all of it.
fn untracked_file(root: &Path, path: String, budget: &mut u64) -> FileDiff {
    let mut file = FileDiff::new(path, FileStatus::Untracked);
    let full = root.join(&file.path);
    let text = match std::fs::symlink_metadata(&full) {
        Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(&full) {
            Ok(target) => target.to_string_lossy().into_owned(),
            Err(e) => {
                file.note = Some(format!("Couldn't read this file: {e}"));
                return file;
            }
        },
        Ok(meta) if meta.len() > MAX_NEW_FILE_BYTES => {
            file.note = Some("Larger than 1 MB".into());
            return file;
        }
        Ok(meta) if meta.len() > *budget => {
            file.note = Some("Too many new files to show".into());
            return file;
        }
        Ok(meta) => {
            *budget -= meta.len();
            match std::fs::read(&full) {
                Ok(bytes) if bytes.contains(&0) => {
                    file.binary = true;
                    return file;
                }
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(text) => text,
                    Err(_) => {
                        file.binary = true;
                        return file;
                    }
                },
                Err(e) => {
                    file.note = Some(format!("Couldn't read this file: {e}"));
                    return file;
                }
            }
        }
        Err(e) => {
            file.note = Some(format!("Couldn't read this file: {e}"));
            return file;
        }
    };
    if text.is_empty() {
        return file;
    }
    let ends_with_newline = text.ends_with('\n');
    let mut lines: Vec<DiffLine> = text
        .lines()
        .enumerate()
        .map(|(ix, line)| DiffLine {
            kind: LineKind::Added,
            old: None,
            new: Some(ix as u32 + 1),
            text: line.to_string(),
        })
        .collect();
    file.additions = lines.len();
    file.hunks.push(Hunk {
        header: format!("@@ -0,0 +1,{} @@", lines.len()),
        lines: Vec::new(),
    });
    if !ends_with_newline {
        lines.push(no_newline());
    }
    file.hunks[0].lines = lines;
    file
}

fn no_newline() -> DiffLine {
    DiffLine {
        kind: LineKind::NoNewline,
        old: None,
        new: None,
        text: "No newline at end of file".into(),
    }
}

/// Reads `git diff` output (with `a/` and `b/` prefixes) into files.
pub fn parse(text: &str) -> Vec<FileDiff> {
    let mut files: Vec<FileDiff> = Vec::new();
    // Lines the current hunk still has on each side.
    let (mut old_left, mut new_left) = (0u32, 0u32);
    let (mut old_line, mut new_line) = (0u32, 0u32);
    for line in text.lines() {
        if let Some(file) = files.last_mut()
            && let Some(hunk) = file.hunks.last_mut()
        {
            if old_left > 0 || new_left > 0 {
                let (kind, rest) = match line.as_bytes().first() {
                    Some(b'+') => (LineKind::Added, &line[1..]),
                    Some(b'-') => (LineKind::Removed, &line[1..]),
                    Some(b' ') => (LineKind::Context, &line[1..]),
                    // Some tools strip the space of an empty context line.
                    None => (LineKind::Context, ""),
                    Some(b'\\') => {
                        hunk.lines.push(no_newline());
                        continue;
                    }
                    _ => {
                        // Malformed: give up on this hunk.
                        (old_left, new_left) = (0, 0);
                        (LineKind::NoNewline, "")
                    }
                };
                if old_left > 0 || new_left > 0 {
                    let (old, new) = match kind {
                        LineKind::Added => {
                            new_left = new_left.saturating_sub(1);
                            file.additions += 1;
                            new_line += 1;
                            (None, Some(new_line - 1))
                        }
                        LineKind::Removed => {
                            old_left = old_left.saturating_sub(1);
                            file.deletions += 1;
                            old_line += 1;
                            (Some(old_line - 1), None)
                        }
                        _ => {
                            old_left = old_left.saturating_sub(1);
                            new_left = new_left.saturating_sub(1);
                            old_line += 1;
                            new_line += 1;
                            (Some(old_line - 1), Some(new_line - 1))
                        }
                    };
                    hunk.lines.push(DiffLine {
                        kind,
                        old,
                        new,
                        text: rest.to_string(),
                    });
                    continue;
                }
            } else if line.starts_with('\\') {
                hunk.lines.push(no_newline());
                continue;
            }
        }

        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.push(FileDiff::new(
                header_path(rest).unwrap_or_default(),
                FileStatus::Modified,
            ));
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if line.starts_with("new file mode") {
            file.status = FileStatus::Added;
        } else if line.starts_with("deleted file mode") {
            file.status = FileStatus::Deleted;
        } else if let Some(path) = line.strip_prefix("rename from ") {
            file.status = FileStatus::Renamed;
            file.old_path = Some(unquote(path));
        } else if let Some(path) = line.strip_prefix("rename to ") {
            file.status = FileStatus::Renamed;
            file.path = unquote(path);
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            file.binary = true;
        } else if let Some(path) = line.strip_prefix("--- ") {
            if let Some(path) = side_path(path, "a/")
                && file.status != FileStatus::Renamed
                && file.path.is_empty()
            {
                file.path = path;
            }
        } else if let Some(path) = line.strip_prefix("+++ ") {
            if let Some(path) = side_path(path, "b/") {
                file.path = path;
            }
        } else if let Some((old, new)) = hunk_range(line) {
            (old_line, old_left) = old;
            (new_line, new_left) = new;
            // A side starting at 0 is empty; its first line would be 1.
            old_line = old_line.max(1);
            new_line = new_line.max(1);
            file.hunks.push(Hunk {
                header: line.to_string(),
                lines: Vec::new(),
            });
        }
    }
    files
}

/// The start and length of each side of `@@ -a,b +c,d @@`.
fn hunk_range(line: &str) -> Option<((u32, u32), (u32, u32))> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let side = |s: &str| -> Option<(u32, u32)> {
        match s.split_once(',') {
            Some((start, len)) => Some((start.parse().ok()?, len.parse().ok()?)),
            None => Some((s.parse().ok()?, 1)),
        }
    };
    Some((side(old)?, side(new)?))
}

/// The path of a `---`/`+++` line, without its `prefix`; `None` for
/// `/dev/null`.
fn side_path(path: &str, prefix: &str) -> Option<String> {
    // Git ends names with a space in a tab, for patch(1).
    let path = path.strip_suffix('\t').unwrap_or(path);
    if path == "/dev/null" {
        return None;
    }
    let path = unquote(path);
    Some(
        path.strip_prefix(prefix)
            .map(str::to_string)
            .unwrap_or(path),
    )
}

/// The path of `diff --git a/x b/x`, for files without `---`/`+++` lines
/// (binary, mode-only); renames name theirs separately.
fn header_path(rest: &str) -> Option<String> {
    if rest.starts_with('"') {
        // `"a/…" "b/…"` or `"a/…" b/…`: take the second.
        let end = quoted_end(rest)?;
        let second = rest[end..].trim_start();
        let path = unquote(second);
        return Some(path.strip_prefix("b/").unwrap_or(&path).to_string());
    }
    if rest.ends_with('"') {
        let start = rest.rfind(" \"")?;
        let path = unquote(&rest[start + 1..]);
        return Some(path.strip_prefix("b/").unwrap_or(&path).to_string());
    }
    // `a/P b/P`: both halves are the same path.
    let rest = rest.strip_prefix("a/")?;
    let half = rest.len().checked_sub(3)? / 2;
    let (old, new) = (rest.get(..half)?, rest.get(half..)?);
    new.strip_prefix(" b/")
        .filter(|new| *new == old)
        .map(str::to_string)
}

/// The byte just past the closing quote of the quoted string `s` starts with.
fn quoted_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// Undoes git's C-style quoting of a path; anything unquoted is returned
/// as is.
fn unquote(s: &str) -> String {
    let Some(inner) = s
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .filter(|_| s.len() >= 2)
    else {
        return s.to_string();
    };
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' || i + 1 == bytes.len() {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let c = bytes[i + 1];
        i += 2;
        out.push(match c {
            b'a' => 7,
            b'b' => 8,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 11,
            b'f' => 12,
            b'r' => b'\r',
            b'0'..=b'7' => {
                let mut value = u32::from(c - b'0');
                for _ in 0..2 {
                    match bytes.get(i) {
                        Some(d @ b'0'..=b'7') => {
                            value = value * 8 + u32::from(d - b'0');
                            i += 1;
                        }
                        _ => break,
                    }
                }
                value as u8
            }
            other => other,
        });
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git;

    fn kinds(hunk: &Hunk) -> Vec<(LineKind, Option<u32>, Option<u32>, &str)> {
        hunk.lines
            .iter()
            .map(|l| (l.kind, l.old, l.new, l.text.as_str()))
            .collect()
    }

    #[::core::prelude::v1::test]
    fn parses_hunks_with_line_numbers() {
        let files = parse(
            "diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,3 @@ fn main() {
 one
-two
+deux
 three
@@ -10,2 +10,3 @@
 ten
+--- not a header
 eleven
",
        );
        assert_eq!(files.len(), 1);
        let file = &files[0];
        assert_eq!(file.path, "src/a.rs");
        assert_eq!(file.status, FileStatus::Modified);
        assert_eq!((file.additions, file.deletions), (2, 1));
        assert_eq!(file.hunks.len(), 2);
        assert_eq!(file.hunks[0].header, "@@ -1,3 +1,3 @@ fn main() {");
        use LineKind::*;
        assert_eq!(
            kinds(&file.hunks[0]),
            [
                (Context, Some(1), Some(1), "one"),
                (Removed, Some(2), None, "two"),
                (Added, None, Some(2), "deux"),
                (Context, Some(3), Some(3), "three"),
            ]
        );
        assert_eq!(
            kinds(&file.hunks[1]),
            [
                (Context, Some(10), Some(10), "ten"),
                (Added, None, Some(11), "--- not a header"),
                (Context, Some(11), Some(12), "eleven"),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn parses_added_deleted_renamed_and_binary_files() {
        let files = parse(
            "diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..3b18e51
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+hello
+world
\\ No newline at end of file
diff --git a/gone.txt b/gone.txt
deleted file mode 100644
index 3b18e51..0000000
--- a/gone.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/moved.rs b/dir/moved.rs
similarity index 80%
rename from moved.rs
rename to dir/moved.rs
index 1..2 100644
--- a/moved.rs
+++ b/dir/moved.rs
@@ -1 +1 @@
-a
+b
diff --git a/logo.png b/logo.png
index 1..2 100644
Binary files a/logo.png and b/logo.png differ
",
        );
        let summary: Vec<_> = files
            .iter()
            .map(|f| (f.path.as_str(), f.old_path.as_deref(), f.status, f.binary))
            .collect();
        use FileStatus::*;
        assert_eq!(
            summary,
            [
                ("new.txt", None, Added, false),
                ("gone.txt", None, Deleted, false),
                ("new name.txt", Some("old name.txt"), Renamed, false),
                ("dir/moved.rs", Some("moved.rs"), Renamed, false),
                ("logo.png", None, Modified, true),
            ]
        );
        assert_eq!(files[0].additions, 2);
        assert_eq!(files[0].hunks[0].lines[0].new, Some(1));
        assert_eq!(files[0].hunks[0].lines[2].kind, LineKind::NoNewline);
        assert_eq!(files[1].hunks[0].lines[0].old, Some(1));
        assert_eq!(files[1].deletions, 1);
        assert!(files[2].hunks.is_empty());
        assert_eq!((files[3].additions, files[3].deletions), (1, 1));
    }

    #[::core::prelude::v1::test]
    fn unquotes_paths() {
        assert_eq!(unquote(r#""a\"b\\c\tñ\303\251""#), "a\"b\\c\tñé");
        assert_eq!(unquote("plain"), "plain");
        assert_eq!(
            side_path("\"b/with \\\"quote\\\"\"", "b/").as_deref(),
            Some("with \"quote\"")
        );
        assert_eq!(
            side_path("b/has space\t", "b/").as_deref(),
            Some("has space")
        );
        assert_eq!(side_path("/dev/null", "a/"), None);
        assert_eq!(header_path("a/x y b/x y").as_deref(), Some("x y"));
        assert_eq!(header_path(r#""a/q\"" "b/q\"""#).as_deref(), Some("q\""));
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        git(path, &["init", "-q", "-b", "main"]).unwrap();
        git(path, &["config", "user.email", "t@example.com"]).unwrap();
        git(path, &["config", "user.name", "T"]).unwrap();
        git(path, &["config", "commit.gpgsign", "false"]).unwrap();
        dir
    }

    fn summary(changes: &Changes) -> Vec<(String, FileStatus, usize, usize, bool)> {
        let Changes::Files { files, .. } = changes else {
            panic!("expected files, got {changes:?}");
        };
        files
            .iter()
            .map(|f| (f.path.clone(), f.status, f.additions, f.deletions, f.binary))
            .collect()
    }

    #[::core::prelude::v1::test]
    fn loads_staged_unstaged_and_untracked_changes() {
        let dir = repo();
        let path = dir.path();
        std::fs::write(path.join("a.txt"), "one\ntwo\n").unwrap();
        git(path, &["add", "."]).unwrap();
        git(path, &["commit", "-q", "-m", "init"]).unwrap();
        assert!(summary(&load(path)).is_empty());

        std::fs::write(path.join("a.txt"), "one\n2\n").unwrap();
        std::fs::write(path.join("staged.txt"), "s\n").unwrap();
        git(path, &["add", "staged.txt"]).unwrap();
        std::fs::create_dir(path.join("sub")).unwrap();
        std::fs::write(path.join("sub/new.rs"), "fn x() {}").unwrap();
        std::fs::write(path.join("blob.bin"), [1u8, 0, 2]).unwrap();

        use FileStatus::*;
        let expected = [
            ("a.txt".to_string(), Modified, 1, 1, false),
            ("blob.bin".to_string(), Untracked, 0, 0, true),
            ("staged.txt".to_string(), Added, 1, 0, false),
            ("sub/new.rs".to_string(), Untracked, 1, 0, false),
        ];
        let changes = load(path);
        assert_eq!(summary(&changes), expected);
        // From a subfolder, paths stay relative to the root.
        assert_eq!(summary(&load(&path.join("sub"))), expected);
        let Changes::Files { root, files } = changes else {
            unreachable!()
        };
        assert_eq!(root.canonicalize().unwrap(), path.canonicalize().unwrap());
        let new = &files[3].hunks[0];
        assert_eq!(new.header, "@@ -0,0 +1,1 @@");
        assert_eq!(new.lines[0].text, "fn x() {}");
        assert_eq!(new.lines[1].kind, LineKind::NoNewline);
    }

    #[::core::prelude::v1::test]
    fn loads_a_repo_without_commits() {
        let dir = repo();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        git(dir.path(), &["add", "a.txt"]).unwrap();
        std::fs::write(dir.path().join("b.txt"), "b\n").unwrap();
        assert_eq!(
            summary(&load(dir.path())),
            [
                ("a.txt".to_string(), FileStatus::Added, 1, 0, false),
                ("b.txt".to_string(), FileStatus::Untracked, 1, 0, false),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn a_plain_folder_is_not_a_repo() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path()), Changes::NotARepo);
    }
}
