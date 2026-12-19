//! The vectors in `testdata` are only worth something if the Swift side
//! (`apps/ios/GirardKit`) replays them, and that only happens in CI's
//! `ios-kit` job (`.github/workflows/ios.yml`) on macOS. These checks run
//! anywhere cargo does and fail when a vector has no Swift test loading it or
//! the CI wiring that runs GirardKit's tests on protocol changes goes away.

use std::path::{Path, PathBuf};

const WORKFLOW: &str = ".github/workflows/ios.yml";
const SWIFT_TEST: &str = "swift test --package-path apps/ios/GirardKit";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn swift_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            swift_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "swift") {
            out.push(path);
        }
    }
}

/// `source` without its `//` and `/* */` comments; string literals are kept
/// whole, so a `//` inside one isn't taken for a comment.
fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' | '\n' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        out.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// The vector files a Swift test (comments stripped) loads: either directly,
/// `Vectors.load("name.json")`, or as a parameterized test's argument,
/// `@Test(arguments: ["a.json", …])`, whose function calls `Vectors.load`.
fn loaded_vectors(source: &str) -> Vec<String> {
    let quoted = |text: &str| -> Vec<String> {
        text.split('"')
            .skip(1)
            .step_by(2)
            .filter(|s| s.ends_with(".json"))
            .map(str::to_owned)
            .collect()
    };
    let mut names = Vec::new();
    for call in source.split("Vectors.load(").skip(1) {
        if let Some(argument) = call.strip_prefix('"') {
            names.extend(argument.split('"').next().map(str::to_owned));
        }
    }
    for test in source.split("@Test(").skip(1) {
        let Some((attribute, body)) = test.split_once(')') else {
            continue;
        };
        // Up to the next test, which is this one's function and nothing else.
        let body = body.split("@Test").next().unwrap_or(body);
        if attribute.contains("arguments:") && body.contains("Vectors.load(") {
            names.extend(quoted(attribute));
        }
    }
    names
}

#[test]
fn every_vector_is_loaded_by_a_swift_test() {
    let mut files = Vec::new();
    swift_files(&repository().join("apps/ios/GirardKit/Tests"), &mut files);
    let sources: Vec<String> = files
        .iter()
        .map(|path| strip_comments(&read(path)))
        .collect();
    let loaded: Vec<String> = sources
        .iter()
        .flat_map(|source| loaded_vectors(source))
        .collect();

    let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let mut vectors = 0;
    for entry in std::fs::read_dir(&testdata).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if !name.ends_with(".json") {
            continue;
        }
        vectors += 1;
        assert!(
            loaded.contains(&name),
            "testdata/{name} isn't loaded by any Swift test in apps/ios/GirardKit/Tests \
             (`Vectors.load(\"{name}\")`)"
        );
    }
    assert!(vectors > 0, "no vectors in {}", testdata.display());

    assert!(
        sources
            .iter()
            .any(|source| source.contains("\"crates/remote_protocol/testdata\"")),
        "GirardKit's tests no longer read the vectors from crates/remote_protocol/testdata"
    );
}

/// The `jobs:` entries of a workflow, as (name, lines), read by indentation:
/// a job starts at two spaces, its keys sit at four.
fn jobs(workflow: &str) -> Vec<(String, Vec<&str>)> {
    let mut jobs: Vec<(String, Vec<&str>)> = Vec::new();
    let mut in_jobs = false;
    for line in workflow.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            in_jobs = line.trim_end() == "jobs:";
        } else if in_jobs {
            if let Some(name) = line
                .strip_prefix("  ")
                .and_then(|rest| rest.strip_suffix(':'))
                && !name.starts_with([' ', '#'])
            {
                jobs.push((name.to_owned(), Vec::new()));
            } else if let Some((_, lines)) = jobs.last_mut() {
                lines.push(line);
            }
        }
    }
    jobs
}

#[test]
fn ci_runs_the_swift_tests_on_protocol_changes() {
    let workflow = read(&repository().join(WORKFLOW));
    let on = workflow
        .split("\non:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .unwrap_or_else(|| panic!("{WORKFLOW} has no `on:` block"));
    assert!(
        on.contains("pull_request:") && on.contains("- crates/remote_protocol/**"),
        "{WORKFLOW} must run on pull requests that touch crates/remote_protocol/**"
    );

    let jobs = jobs(&workflow);
    let (name, lines) = jobs
        .iter()
        .find(|(_, lines)| lines.iter().any(|line| line.contains(SWIFT_TEST)))
        .unwrap_or_else(|| panic!("no job in {WORKFLOW} runs `{SWIFT_TEST}`"));
    assert!(
        !lines.iter().any(|line| line.starts_with("    if:")),
        "{WORKFLOW}'s `{name}` job runs GirardKit's tests but has an `if:`, so it can be \
         skipped on protocol pull requests"
    );
    assert!(
        !lines.iter().any(|line| line.starts_with("    needs:")),
        "{WORKFLOW}'s `{name}` job runs GirardKit's tests but waits on another job, \
         which can skip it"
    );
}

#[test]
fn the_wiring_checks_catch_what_they_guard() {
    let commented = strip_comments("// Vectors.load(\"push.json\")\nlet s = \"see push.json\"\n");
    assert!(loaded_vectors(&commented).is_empty());
    let url = strip_comments("let u = \"https://x\"; let v = try Vectors.load(\"a.json\")");
    assert_eq!(loaded_vectors(&url), ["a.json"]);
    let parameterized = "@Test(arguments: [\"a.json\", \"b.json\"])\nfunc f(file: String) {\n\
                         let v = try Vectors.load(file) }\n@Test(arguments: [\"c.json\"])\nfunc g() {}";
    assert_eq!(loaded_vectors(parameterized), ["a.json", "b.json"]);

    let gated = "on:\n  pull_request:\njobs:\n  ios-kit:\n    if: false\n    steps:\n      - run: x\n  b:\n    steps: []\n";
    let jobs = jobs(gated);
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0].0, "ios-kit");
    assert!(jobs[0].1.contains(&"    if: false"));
}
