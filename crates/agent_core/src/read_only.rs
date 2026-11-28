//! Shell commands and paths that only read inside the folders Girard lets
//! an agent read (its skills), which harnesses allow without asking.
//! Deliberately narrow: whatever isn't understood here is left to the user.

use std::path::{Component, Path, PathBuf};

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

/// `dirs` made canonical, so [`reads_within`] and [`path_within`] compare
/// them with resolved paths; a folder that can't be resolved stays as given.
pub fn canonical_dirs(dirs: &[PathBuf]) -> Vec<PathBuf> {
    dirs.iter()
        .map(|d| d.canonicalize().unwrap_or_else(|_| d.clone()))
        .collect()
}

/// Whether absolute `path` is inside `dirs`, which are canonical.
pub fn path_within(path: &str, dirs: &[PathBuf]) -> bool {
    Path::new(path).is_absolute() && resolve(None, path).is_some_and(|p| inside(&p, dirs))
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
pub fn reads_within(command: &str, dirs: &[PathBuf]) -> bool {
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
            // Following symlinks leads out of the folders.
            if args
                .iter()
                .any(|a| FIND_UNSAFE.contains(&a.as_str()) || a == "-L" || a == "-follow")
            {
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
            if program == "rg"
                && (short('z') || short('L') || long("search-zip") || long("pre") || long("follow"))
            {
                return false;
            }
            // Recursing through symlinks leads out of the folders.
            if program == "grep" && (short('R') || long("dereference-recursive")) {
                return false;
            }
            let [_pattern, files @ ..] = positionals.as_slice() else {
                return false;
            };
            reads_base = program == "rg" || short('r') || long("recursive");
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
        p.chars().all(|c| c.is_ascii_digit()) || expands_within(base, p, dirs)
    })
}

/// Whether shell word `arg`, relative to `base`, names only paths inside
/// `dirs` once the shell expands its globs.
fn expands_within(base: Option<&Path>, arg: &str, dirs: &[PathBuf]) -> bool {
    if arg.contains(['*', '?', '[']) {
        let Some(pattern) = absolute(base, arg).and_then(|p| p.to_str().map(str::to_owned)) else {
            return false;
        };
        let Ok(matches) = glob::glob(&pattern) else {
            return false;
        };
        let mut matched = false;
        for path in matches {
            // A match may be a symlink out.
            let Some(path) = path.ok().and_then(|p| resolve(None, p.to_str()?)) else {
                return false;
            };
            if !inside(&path, dirs) {
                return false;
            }
            matched = true;
        }
        // Without a match, the shell passes the word as written.
        if matched {
            return true;
        }
    }
    resolve(base, arg).is_some_and(|p| inside(&p, dirs))
}

/// A `sed` script printing a line or a range of lines: `12p`, `1,50p`.
fn prints_lines(script: &str) -> bool {
    let Some(range) = script.strip_suffix('p') else {
        return false;
    };
    let mut ends = range.splitn(2, ',');
    ends.all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

/// `arg` made absolute against `base`; `None` when it is relative without one.
fn absolute(base: Option<&Path>, arg: &str) -> Option<PathBuf> {
    let path = Path::new(arg);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        base?.join(path)
    })
}

/// `arg` as a canonical path, relative to `base`; `None` when it is relative
/// without a base, or climbs above the root or out of a missing folder.
/// Resolved one component at a time, as the kernel does: a `..` after a
/// symlink leaves where the symlink points, not where it is. Missing files
/// keep the rest as written.
fn resolve(base: Option<&Path>, arg: &str) -> Option<PathBuf> {
    let mut resolved = PathBuf::new();
    let mut exists = true;
    for component in absolute(base, arg)?.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !exists || !resolved.pop() {
                    return None;
                }
            }
            Component::Normal(name) => {
                resolved.push(name);
                if exists {
                    match resolved.canonicalize() {
                        Ok(path) => resolved = path,
                        Err(_) => exists = false,
                    }
                }
            }
            c => resolved.push(c),
        }
    }
    Some(resolved)
}

fn inside(path: &Path, dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|d| path.starts_with(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Skills {
        root: PathBuf,
    }

    impl Skills {
        fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("agent-core-read-only-{}", uuid_like()))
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

    #[cfg(unix)]
    #[test]
    fn symlinks_out_are_outside() {
        let s = Skills::new();
        let outside = s.root.parent().unwrap().join("secrets");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("config"), "x").unwrap();
        std::fs::write(outside.join("id_rsa"), "x").unwrap();
        let skill = s.root.join("mylearnings");
        std::os::unix::fs::symlink(outside.join("config"), skill.join("link")).unwrap();
        std::os::unix::fs::symlink(&outside, skill.join("dir")).unwrap();
        for command in [
            "cat SKILLS/mylearnings/link",
            "cat SKILLS/mylearnings/link/../id_rsa",
            "cat SKILLS/mylearnings/dir/../secrets/id_rsa",
            "cat SKILLS/mylearnings/*",
            "cat SKILLS/mylearnings/l?nk",
            "cat SKILLS/missing/../../secrets/id_rsa",
            "find -L SKILLS",
            "find SKILLS -follow",
            "grep -R x SKILLS",
            "rg -L x SKILLS",
            "rg --follow x SKILLS",
        ] {
            assert!(!s.allows(command), "{command}");
        }
        let link = skill.join("link/../id_rsa").display().to_string();
        assert!(!path_within(&link, &s.dirs()));
        // Globs matching only files inside still read inside.
        assert!(s.allows("cat SKILLS/mylearnings/*.md"));
        assert!(s.allows("grep -rn x SKILLS"));
    }

    #[test]
    fn paths_inside_only() {
        let s = Skills::new();
        let skill = s.root.join("mylearnings/SKILL.md").display().to_string();
        assert!(path_within(&skill, &s.dirs()));
        assert!(!path_within("/etc/passwd", &s.dirs()));
        assert!(!path_within("SKILL.md", &s.dirs()));
        assert!(!path_within(
            &format!("{}/../../etc", s.root.display()),
            &s.dirs()
        ));
        assert!(!path_within(&skill, &[]));
    }
}
