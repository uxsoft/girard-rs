//! Tool calls that only read inside the folders Girard lets the agent read
//! (its skills), which Girard allows without asking. Copilot CLI ignores
//! `--add-dir` over ACP, and in Agent mode asks before every shell command.
//! Deliberately narrow: whatever isn't understood here is left to the user.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

/// Programs that only read files, given the argument checks in [`reads`].
const READERS: &[&str] = &[
    "cat", "head", "tail", "ls", "wc", "grep", "rg", "find", "sed",
];
/// Characters that redirect, substitute, expand, escape or comment.
const FORBIDDEN: &[char] = &['>', '<', '$', '`', '(', ')', '{', '}', '~', '\\', '#', '\r'];
/// `find` primaries that run commands, write files or read a list of paths.
const FIND_UNSAFE: &[&str] = &[
    "-exec",
    "-execdir",
    "-ok",
    "-okdir",
    "-delete",
    "-fprint",
    "-fprint0",
    "-fprintf",
    "-fls",
    "-files0-from",
    "-D",
];

/// Whether ACP tool call `call` only reads inside `dirs`, which are
/// canonical.
pub(super) fn auto_allowed(call: &Value, dirs: &[PathBuf]) -> bool {
    if dirs.is_empty() {
        return false;
    }
    match call["kind"].as_str() {
        Some("read") => {
            let paths: Vec<&str> = call["locations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["path"].as_str())
                .chain(call["rawInput"]["path"].as_str())
                .collect();
            !paths.is_empty()
                && paths.iter().all(|p| {
                    Path::new(p).is_absolute() && resolve(None, p).is_some_and(|p| inside(&p, dirs))
                })
        }
        Some("execute") => call["rawInput"]["command"]
            .as_str()
            .is_some_and(|c| reads_within(c, dirs)),
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sep {
    /// The start or end of the command, `;` or a newline.
    Seq,
    And,
    Or,
    Pipe,
}

/// Whether shell `command` only reads files inside `dirs`. Relative paths
/// resolve against an absolute `cd` earlier in the command, never against
/// the shell's working directory, which Girard doesn't know.
pub(super) fn reads_within(command: &str, dirs: &[PathBuf]) -> bool {
    if dirs.is_empty() || command.contains(FORBIDDEN) {
        return false;
    }
    let Some(parts) = split(command) else {
        return false;
    };
    let mut base: Option<PathBuf> = None;
    parts.into_iter().all(|(before, part, after)| {
        let Some(words) = shlex::split(part) else {
            return false;
        };
        let Some((program, args)) = words.split_first() else {
            return part.trim().is_empty();
        };
        if program == "cd" {
            // In a pipeline `cd` runs in a subshell; after `||` the next
            // part runs only when it failed.
            if before == Sep::Pipe || matches!(after, Sep::Pipe | Sep::Or) {
                return false;
            }
            let [dir] = args else {
                return false;
            };
            let Some(dir) = resolve(base.as_deref(), dir).filter(|d| d.is_dir() && inside(d, dirs))
            else {
                return false;
            };
            base = Some(dir);
            return true;
        }
        reads(program, args, base.as_deref(), dirs)
    })
}

/// `command` split at unquoted `;`, `&&`, `||`, `|` and newlines, each part
/// with the separators before and after it. `None` for a lone `&` or an
/// unclosed quote.
fn split(command: &str) -> Option<Vec<(Sep, &str, Sep)>> {
    let bytes = command.as_bytes();
    let mut parts = Vec::new();
    let (mut quote, mut start, mut before, mut i) = (None, 0, Sep::Seq, 0);
    while i < bytes.len() {
        let c = bytes[i];
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        let (sep, len) = match (c, bytes.get(i + 1)) {
            (b'\'' | b'"', _) => {
                quote = Some(c);
                i += 1;
                continue;
            }
            (b'&', Some(b'&')) => (Sep::And, 2),
            (b'|', Some(b'|')) => (Sep::Or, 2),
            (b'|', _) => (Sep::Pipe, 1),
            (b';' | b'\n', _) => (Sep::Seq, 1),
            (b'&', _) => return None,
            _ => {
                i += 1;
                continue;
            }
        };
        parts.push((before, &command[start..i], sep));
        before = sep;
        i += len;
        start = i;
    }
    if quote.is_some() {
        return None;
    }
    parts.push((before, &command[start..], Sep::Seq));
    Some(parts)
}

/// Whether `program args` only reads inside `dirs`, relative paths resolving
/// against `base`.
fn reads(program: &str, args: &[String], base: Option<&Path>, dirs: &[PathBuf]) -> bool {
    if !READERS.contains(&program) {
        return false;
    }
    let (mut options, mut positionals, mut ended) = (Vec::new(), Vec::new(), false);
    for arg in args {
        if !ended && arg == "--" {
            ended = true;
        } else if !ended && arg.len() > 1 && arg.starts_with('-') {
            options.push(arg.as_str());
        } else {
            positionals.push(arg.as_str());
        }
    }
    // A short option, alone or in a cluster, or a long one.
    let short = |letter: char| {
        options
            .iter()
            .any(|o| !o.starts_with("--") && o[1..].contains(letter))
    };
    let long = |name: &str| {
        options
            .iter()
            .any(|o| o.strip_prefix("--").is_some_and(|l| l.starts_with(name)))
    };
    // Without paths, these read the working directory.
    let mut reads_base = false;
    let paths: Vec<&str> = match program {
        "find" => {
            if args.iter().any(|a| FIND_UNSAFE.contains(&a.as_str())) {
                return false;
            }
            let start = args
                .iter()
                .take_while(|a| matches!(a.as_str(), "-H" | "-L" | "-P") || a.starts_with("-O"))
                .count();
            reads_base = true;
            args[start..]
                .iter()
                .take_while(|a| !a.starts_with('-') && *a != "!")
                .map(String::as_str)
                .collect()
        }
        "sed" => {
            // Only printing lines by number: `sed -n 1,50p FILE`.
            let [script, files @ ..] = positionals.as_slice() else {
                return false;
            };
            if options != ["-n"] || !prints_lines(script) {
                return false;
            }
            files.to_vec()
        }
        "grep" | "rg" => {
            // Patterns from a file, or as options, which would make the
            // first positional a path; rg's preprocessors run programs.
            if short('f') || long("file") || short('e') || long("regexp") {
                return false;
            }
            if program == "rg" && (short('z') || long("search-zip") || long("pre")) {
                return false;
            }
            let [_pattern, files @ ..] = positionals.as_slice() else {
                return false;
            };
            reads_base = program == "rg"
                || short('r')
                || short('R')
                || long("recursive")
                || long("dereference-recursive");
            files.to_vec()
        }
        "wc" if long("files0-from") => return false,
        "ls" => {
            reads_base = true;
            positionals
        }
        _ => positionals,
    };
    if paths.is_empty() && reads_base {
        return base.is_some();
    }
    paths.iter().all(|p| {
        // Option values like `head -n 150`.
        p.chars().all(|c| c.is_ascii_digit()) || resolve(base, p).is_some_and(|p| inside(&p, dirs))
    })
}

/// A `sed` script printing a line or a range of lines: `12p`, `1,50p`.
fn prints_lines(script: &str) -> bool {
    let Some(range) = script.strip_suffix('p') else {
        return false;
    };
    let mut ends = range.splitn(2, ',');
    ends.all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// `arg` as a canonical path, relative to `base`; `None` when it is relative
/// without a base, or climbs above the root.
fn resolve(base: Option<&Path>, arg: &str) -> Option<PathBuf> {
    let path = Path::new(arg);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base?.join(path)
    };
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normal.pop() {
                    return None;
                }
            }
            c => normal.push(c),
        }
    }
    // Symlinks resolved as far as the path exists; globs and missing files
    // keep the rest as written.
    Some(
        normal
            .ancestors()
            .find_map(|a| Some(a.canonicalize().ok()?.join(normal.strip_prefix(a).ok()?)))
            .unwrap_or(normal),
    )
}

fn inside(path: &Path, dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|d| path.starts_with(d))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Skills {
        root: PathBuf,
    }

    impl Skills {
        fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("copilot-read-only-{}", uuid_like()))
                .join("skills");
            std::fs::create_dir_all(root.join("mylearnings/references")).unwrap();
            std::fs::write(root.join("mylearnings/SKILL.md"), "x").unwrap();
            std::fs::write(
                root.join("mylearnings/references/portal-navigation.md"),
                "x",
            )
            .unwrap();
            let root = root.canonicalize().unwrap();
            Self { root }
        }

        fn dirs(&self) -> Vec<PathBuf> {
            vec![self.root.clone()]
        }

        fn allows(&self, command: &str) -> bool {
            let command = command.replace("SKILLS", &self.root.display().to_string());
            reads_within(&command, &self.dirs())
        }
    }

    impl Drop for Skills {
        fn drop(&mut self) {
            std::fs::remove_dir_all(self.root.parent().unwrap()).ok();
        }
    }

    fn uuid_like() -> String {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        format!(
            "{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )
    }

    #[test]
    fn allows_reads_of_the_skills() {
        let s = Skills::new();
        for command in [
            "cat SKILLS/mylearnings/SKILL.md | head -150; ls SKILLS/mylearnings",
            "cd SKILLS/mylearnings/references; ls; grep -n -A25 \"Sign-in failure\" portal-navigation.md",
            "sed -n '1,50p' SKILLS/mylearnings/SKILL.md",
            "head -n 20 SKILLS/mylearnings/SKILL.md && wc -l SKILLS/mylearnings/*.md",
            "find SKILLS -name '*.md'",
            "grep -rn 'Sign in' SKILLS/mylearnings",
            "cat SKILLS/mylearnings/./references/../SKILL.md",
            "cat SKILLS/mylearnings/SKILL.md\nls SKILLS",
        ] {
            assert!(s.allows(command), "{command}");
        }
    }

    #[test]
    fn leaves_anything_else_to_the_user() {
        let s = Skills::new();
        for command in [
            "cat /etc/passwd",
            "cat SKILLS/mylearnings/SKILL.md /etc/hosts",
            "cat SKILLS/../../../../etc/passwd",
            "cat SKILL.md",
            "ls",
            "cd SKILLS/mylearnings | cat SKILL.md",
            "cd SKILLS/missing || cat SKILL.md",
            "cd /etc; cat passwd",
            "cat SKILLS/mylearnings/SKILL.md > /tmp/out",
            "cat $(echo /etc/passwd)",
            "cat `echo /etc/passwd`",
            "cat ~/.ssh/id_rsa",
            "cat SKILLS/mylearnings/SKILL.md & rm -rf /",
            "find SKILLS -exec rm {} ;",
            "find SKILLS -delete",
            "find -L /etc",
            "sed -i 's/a/b/' SKILLS/mylearnings/SKILL.md",
            "sed -n 'w /tmp/x' SKILLS/mylearnings/SKILL.md",
            "grep -f /etc/passwd SKILLS",
            "grep -e x /etc/passwd",
            "grep -r x",
            "rg --pre cat x SKILLS",
            "rm SKILLS/mylearnings/SKILL.md",
            "FOO=1 cat SKILLS/mylearnings/SKILL.md",
            "cat 'SKILLS/mylearnings/SKILL.md",
            "python3 SKILLS/mylearnings/SKILL.md",
        ] {
            assert!(!s.allows(command), "{command}");
        }
        assert!(!reads_within("cat /etc/passwd", &[]));
    }

    #[test]
    fn allows_file_reads_inside_only() {
        let s = Skills::new();
        let skill = s.root.join("mylearnings/SKILL.md").display().to_string();
        let read = |path: &str| json!({"kind": "read", "rawInput": {"path": path}, "locations": [{"path": path}]});
        assert!(auto_allowed(&read(&skill), &s.dirs()));
        assert!(!auto_allowed(&read("/etc/passwd"), &s.dirs()));
        assert!(!auto_allowed(&read("SKILL.md"), &s.dirs()));
        assert!(!auto_allowed(&read(&skill), &[]));
        let run = |command: String| json!({"kind": "execute", "rawInput": {"command": command}});
        assert!(auto_allowed(&run(format!("cat {skill}")), &s.dirs()));
        assert!(!auto_allowed(&run("git status".into()), &s.dirs()));
        assert!(!auto_allowed(
            &json!({"kind": "edit", "rawInput": {"path": skill}}),
            &s.dirs()
        ));
    }
}
