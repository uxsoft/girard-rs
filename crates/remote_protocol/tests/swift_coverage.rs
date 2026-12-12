//! The vectors in `testdata` are only worth something if the Swift side
//! (`apps/ios/GirardKit`) replays them, and that only happens in CI's
//! `ios-kit` job on macOS. These checks run anywhere cargo does and fail
//! when a vector has no Swift reader or the CI wiring that runs GirardKit's
//! tests on protocol changes goes away.

use std::path::{Path, PathBuf};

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

#[test]
fn every_vector_is_read_by_a_swift_test() {
    let mut files = Vec::new();
    swift_files(&repository().join("apps/ios/GirardKit/Tests"), &mut files);
    let swift: String = files.iter().map(|path| read(path)).collect();

    let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let mut vectors = 0;
    for entry in std::fs::read_dir(&testdata).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if !name.ends_with(".json") {
            continue;
        }
        vectors += 1;
        assert!(
            swift.contains(&format!("\"{name}\"")),
            "testdata/{name} isn't read by any Swift test in apps/ios/GirardKit/Tests"
        );
    }
    assert!(vectors > 0, "no vectors in {}", testdata.display());

    assert!(
        swift.contains("crates/remote_protocol/testdata"),
        "GirardKit's tests no longer read the vectors from crates/remote_protocol/testdata"
    );
}

#[test]
fn ci_runs_the_swift_tests_on_protocol_changes() {
    let workflow = read(&repository().join(".github/workflows/check.yml"));
    let on = workflow
        .split("\non:\n")
        .nth(1)
        .and_then(|rest| rest.split("\n\n").next())
        .expect("check.yml has no `on:` block");
    assert!(
        on.contains("pull_request:") && on.contains("- crates/remote_protocol/**"),
        "check.yml must run on pull requests that touch crates/remote_protocol/**"
    );
    assert!(
        workflow.contains("swift test --package-path apps/ios/GirardKit"),
        "check.yml must run GirardKit's tests"
    );
}
