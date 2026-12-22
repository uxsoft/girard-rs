use super::*;
use crate::marketplace::SkillPart;

fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn skill_md(name: &str, body: &str) -> String {
    format!("---\nname: {name}\ndescription: {name} things\n---\n\n{body}\n")
}

/// An upstream repository with tags, and a data folder for the test.
struct Upstream {
    _temp: tempfile::TempDir,
    repo: PathBuf,
    _data: store::TestDataDir,
}

impl Upstream {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data = store::TestDataDir::new(temp.path().join("data"));
        let repo = temp.path().join("upstream");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "--initial-branch=main"]).unwrap();
        git(&repo, &["config", "user.name", "Upstream"]).unwrap();
        git(&repo, &["config", "user.email", "up@example.invalid"]).unwrap();
        Self {
            _temp: temp,
            repo,
            _data: data,
        }
    }

    fn commit(&self, tag: Option<&str>) {
        git(&self.repo, &["add", "--all"]).unwrap();
        git(&self.repo, &["commit", "--quiet", "-m", "change"]).unwrap();
        if let Some(tag) = tag {
            git(&self.repo, &["tag", tag]).unwrap();
        }
    }

    fn entry(&self, parts: &[&str], track: Track) -> SkillEntry {
        SkillEntry {
            id: "tools".into(),
            name: "Tools".into(),
            description: "d".into(),
            homepage: String::new(),
            source: format!("file://{}", self.repo.display()),
            track,
            skills: parts
                .iter()
                .map(|p| SkillPart {
                    path: p.to_string(),
                    name: p.rsplit('/').next().unwrap().to_string(),
                })
                .collect(),
            requires: Vec::new(),
            notes_url: None,
            icon: None,
        }
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn versions_pick_the_highest_release() {
    assert_eq!(parse_version("v3.4.0"), Some([3, 4, 0]));
    assert_eq!(parse_version("1.2"), Some([1, 2, 0]));
    assert_eq!(parse_version("V7"), Some([7, 0, 0]));
    for odd in ["1.0.0-rc.1", "latest", "v1.2.3.4", "v", "1..2"] {
        assert_eq!(parse_version(odd), None, "{odd}");
    }
    let listing = "a1\trefs/tags/v3.9.0\n\
                   b2\trefs/tags/v3.10.0\n\
                   c3\trefs/tags/v4.0.0-beta.1\n\
                   d4\trefs/tags/nightly\n";
    assert_eq!(
        highest_release(listing),
        Some(("v3.10.0".to_string(), "b2".to_string())),
        "3.10 beats 3.9; pre-releases and other tags are skipped"
    );
    assert_eq!(highest_release(""), None);
}

#[test]
fn newer_means_a_higher_release_or_another_commit() {
    let have = MarketInstall {
        source: "s".into(),
        skills: vec!["a".into()],
        version: "v1.2.0".into(),
        commit: "c1".into(),
    };
    let release = |version: &str, commit: &str| Release {
        version: version.into(),
        git_ref: version.into(),
        commit: commit.into(),
    };
    assert!(is_newer(&Track::Releases, &release("v1.3.0", "c2"), &have));
    assert!(
        !is_newer(&Track::Releases, &release("v1.1.0", "c0"), &have),
        "a tag that went away is no reason to go back"
    );
    assert!(!is_newer(&Track::Releases, &release("v1.2.0", "c1"), &have));
    assert!(is_newer(&Track::Branch(None), &release("c2", "c2"), &have));
    assert!(!is_newer(&Track::Branch(None), &release("c1", "c1"), &have));
}

#[test]
fn installs_updates_and_removes_releases() {
    let up = Upstream::new();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "first"));
    write(&up.repo, "one/scripts/run.js", "console.log(1)");
    write(&up.repo, "two/SKILL.md", &skill_md("two", "second"));
    write(&up.repo, "unrelated/big.bin", "not wanted");
    up.commit(Some("v1.0.0"));
    // Commits after the release aren't installed.
    write(&up.repo, "one/SKILL.md", &skill_md("one", "unreleased"));
    up.commit(None);

    let entry = up.entry(&["one", "two"], Track::Releases);
    let release = latest(&entry).unwrap();
    assert_eq!(release.version, "v1.0.0");
    let record = install(&entry, &release).unwrap();
    assert_eq!(record.skills, ["one", "two"]);
    let dir = skills::dir();
    assert!(read(&dir.join("one/SKILL.md")).contains("first"));
    assert!(dir.join("one/scripts/run.js").is_file());
    assert!(!dir.join("unrelated").exists(), "only the listed folders");
    assert_eq!(installed("tools").unwrap().version, "v1.0.0");
    assert_eq!(
        skills::marketplace_origins().get("two"),
        Some(&("tools".to_string(), "v1.0.0".to_string()))
    );
    let names: Vec<_> = skills::load().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["one", "two"], "they are global skills");
    skills::set_enabled("one", false).unwrap();

    // A new release drops `two` and changes `one`.
    std::fs::remove_dir_all(up.repo.join("two")).unwrap();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "second release"));
    up.commit(Some("v1.1.0"));
    let entry = up.entry(&["one"], Track::Releases);
    let newer = latest(&entry).unwrap();
    assert!(is_newer(&entry.track, &newer, &installed("tools").unwrap()));
    install(&entry, &newer).unwrap();
    assert!(read(&dir.join("one/SKILL.md")).contains("second release"));
    assert!(
        !dir.join("two").exists(),
        "a skill the release dropped goes"
    );
    assert!(
        !skills::get("one").unwrap().enabled,
        "an update keeps it switched off"
    );
    assert_eq!(
        skills::saved().notified.get("tools").map(String::as_str),
        Some("v1.1.0"),
        "the installed version isn't announced"
    );

    remove("tools").unwrap();
    assert!(!dir.join("one").exists());
    assert!(installed("tools").is_none());
}

#[test]
fn branches_follow_their_head() {
    let up = Upstream::new();
    write(&up.repo, "nested/tool/SKILL.md", &skill_md("tool", "v1"));
    up.commit(None);
    let entry = up.entry(&["nested/tool"], Track::Branch(Some("main".into())));
    let first = latest(&entry).unwrap();
    assert_eq!(first.version.len(), 7);
    install(&entry, &first).unwrap();
    assert!(read(&skills::dir().join("tool/SKILL.md")).contains("v1"));
    write(&up.repo, "nested/tool/SKILL.md", &skill_md("tool", "v2"));
    up.commit(None);
    let second = latest(&entry).unwrap();
    assert!(is_newer(
        &entry.track,
        &second,
        &installed("tools").unwrap()
    ));
    install(&entry, &second).unwrap();
    assert!(read(&skills::dir().join("tool/SKILL.md")).contains("v2"));
}

#[test]
fn a_skill_of_the_same_name_is_left_alone() {
    let up = Upstream::new();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "upstream"));
    up.commit(Some("v1.0.0"));
    skills::save("one", "mine", "my own").unwrap();
    let entry = up.entry(&["one"], Track::Releases);
    let error = install(&entry, &latest(&entry).unwrap()).unwrap_err();
    assert!(error.to_string().contains("already exists"), "{error:#}");
    assert!(skills::get("one").unwrap().body.contains("my own"));
    assert!(installed("tools").is_none());
}

#[test]
fn a_missing_skill_folder_installs_nothing() {
    let up = Upstream::new();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "x"));
    up.commit(Some("v1.0.0"));
    let entry = up.entry(&["one", "missing"], Track::Releases);
    let error = install(&entry, &latest(&entry).unwrap()).unwrap_err();
    assert!(error.to_string().contains("missing/SKILL.md"), "{error:#}");
    assert!(!skills::dir().join("one").exists());
    assert!(installed("tools").is_none());
}

#[test]
fn copies_leave_out_symlinks_and_git() {
    let temp = tempfile::tempdir().unwrap();
    let from = temp.path().join("from");
    write(&from, "SKILL.md", "x");
    write(&from, ".git/config", "secret");
    write(&from, ".hidden", "kept");
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", from.join("link")).unwrap();
    let to = temp.path().join("to");
    copy_tree(&from, &to).unwrap();
    assert!(to.join("SKILL.md").is_file());
    assert!(to.join(".hidden").is_file());
    assert!(!to.join(".git").exists());
    assert!(std::fs::symlink_metadata(to.join("link")).is_err());
}

#[test]
fn marketplace_skills_stay_out_of_the_skills_sync() {
    let up = Upstream::new();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "x"));
    up.commit(Some("v1.0.0"));
    let dir = skills::dir();
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet"]).unwrap();
    write(&dir, ".git/info/exclude", "# mine\n*.tmp\n");
    skills::save("mine", "my skill", "body").unwrap();
    let entry = up.entry(&["one"], Track::Releases);
    install(&entry, &latest(&entry).unwrap()).unwrap();
    let exclude = read(&dir.join(".git/info/exclude"));
    assert!(exclude.starts_with("# mine\n*.tmp\n"), "{exclude}");
    assert!(exclude.contains("\n/one/\n"), "{exclude}");
    let status = String::from_utf8(git(&dir, &["status", "--porcelain"]).unwrap()).unwrap();
    assert_eq!(status.trim(), "?? mine/", "only the user's own skill syncs");
    // Deleting it under Settings → Skills forgets it.
    skills::delete("one").unwrap();
    assert!(installed("tools").is_none());
    assert_eq!(read(&dir.join(".git/info/exclude")), "# mine\n*.tmp\n");
}

#[test]
fn the_block_is_rewritten_in_place() {
    let names = vec!["a".to_string(), "b".to_string()];
    let once = with_block("keep\n", &names);
    assert_eq!(
        once,
        format!("keep\n\n{EXCLUDE_START}\n/a/\n/b/\n{EXCLUDE_END}\n")
    );
    assert_eq!(with_block(&once, &names), once, "stable");
    assert_eq!(with_block(&once, &[]), "keep\n");
    assert_eq!(with_block("", &[]), "");
}

/// Installs Archify from GitHub at its latest release, as the marketplace
/// entry does, or the entry in `MARKETPLACE_URL`'s `skills/archify`.
#[test]
#[ignore = "needs the network"]
fn archify_installs_from_github() {
    let temp = tempfile::tempdir().unwrap();
    let _data = store::TestDataDir::new(temp.path().join("data"));
    let entry = SkillEntry {
        id: "archify".into(),
        name: "Archify".into(),
        description: "d".into(),
        homepage: "https://github.com/tt-a1i/archify".into(),
        source: "https://github.com/tt-a1i/archify.git".into(),
        track: Track::Releases,
        skills: ["archify", "archify-pr"]
            .iter()
            .map(|p| SkillPart {
                path: p.to_string(),
                name: p.to_string(),
            })
            .collect(),
        requires: vec!["node".into()],
        notes_url: None,
        icon: None,
    };
    let release = latest(&entry).unwrap();
    assert!(parse_version(&release.version).is_some(), "{release:?}");
    install(&entry, &release).unwrap();
    let dir = skills::dir();
    for name in ["archify", "archify-pr"] {
        let skill = skills::get(name).unwrap_or_else(|| panic!("{name} loads"));
        assert!(!skill.description.is_empty(), "{name} has a description");
    }
    assert!(!dir.join("README.md").exists(), "only the skill folders");
    let have = installed("archify").unwrap();
    assert_eq!(have.version, release.version);
    assert!(!is_newer(&entry.track, &latest(&entry).unwrap(), &have));
    assert_eq!(
        entry.notes_for(&have.version).unwrap(),
        format!(
            "https://github.com/tt-a1i/archify/releases/tag/{}",
            have.version
        )
    );
}

/// A folder that can't be placed: a dangling symlink where it goes.
#[cfg(unix)]
fn block(name: &str) {
    let dir = skills::dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink("/nonexistent/girard-test", dir.join(name)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_failed_first_install_leaves_nothing_behind() {
    let up = Upstream::new();
    write(&up.repo, "a/SKILL.md", &skill_md("a", "x"));
    write(&up.repo, "b/SKILL.md", &skill_md("b", "x"));
    up.commit(Some("v1.0.0"));
    let dir = skills::dir();
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet"]).unwrap();
    block("b");
    let entry = up.entry(&["a", "b"], Track::Releases);
    assert!(install(&entry, &latest(&entry).unwrap()).is_err());
    assert!(
        !dir.join("a").exists(),
        "the skill placed before goes again"
    );
    assert!(installed("tools").is_none());
    let exclude = read(&dir.join(".git/info/exclude"));
    assert!(!exclude.contains("/a/"), "{exclude}");
}

#[cfg(unix)]
#[test]
fn a_failed_update_puts_the_earlier_version_back() {
    let up = Upstream::new();
    write(&up.repo, "a/SKILL.md", &skill_md("a", "first"));
    up.commit(Some("v1.0.0"));
    let entry = up.entry(&["a"], Track::Releases);
    install(&entry, &latest(&entry).unwrap()).unwrap();
    write(&up.repo, "a/SKILL.md", &skill_md("a", "second"));
    write(&up.repo, "b/SKILL.md", &skill_md("b", "x"));
    up.commit(Some("v2.0.0"));
    block("b");
    let entry = up.entry(&["a", "b"], Track::Releases);
    assert!(install(&entry, &latest(&entry).unwrap()).is_err());
    let dir = skills::dir();
    assert!(read(&dir.join("a/SKILL.md")).contains("first"));
    let have = installed("tools").unwrap();
    assert_eq!(
        (have.version.as_str(), have.skills.as_slice()),
        ("v1.0.0", &["a".to_string()][..])
    );
}

#[test]
fn renaming_keeps_a_marketplace_skill_out_of_the_sync() {
    let up = Upstream::new();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "x"));
    up.commit(Some("v1.0.0"));
    let dir = skills::dir();
    std::fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet"]).unwrap();
    let entry = up.entry(&["one"], Track::Releases);
    install(&entry, &latest(&entry).unwrap()).unwrap();
    skills::rename("one", "uno", "one things", "x").unwrap();
    assert_eq!(installed("tools").unwrap().skills, ["uno"]);
    let exclude = read(&dir.join(".git/info/exclude"));
    assert!(
        exclude.contains("/uno/") && !exclude.contains("/one/"),
        "{exclude}"
    );
    let status = String::from_utf8(git(&dir, &["status", "--porcelain"]).unwrap()).unwrap();
    assert_eq!(status.trim(), "", "nothing to sync");
    // Remove takes the renamed folder.
    remove("tools").unwrap();
    assert!(!dir.join("uno").exists());
}

#[test]
fn the_commit_checked_out_is_recorded() {
    let up = Upstream::new();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "x"));
    up.commit(None);
    // An annotated tag: ls-remote names the tag object, not the commit.
    git(&up.repo, &["tag", "-a", "v1.0.0", "-m", "release"]).unwrap();
    let head = |rev: &str| {
        String::from_utf8(git_stdout(&up.repo, &["rev-parse", rev]).unwrap())
            .unwrap()
            .trim()
            .to_string()
    };
    let entry = up.entry(&["one"], Track::Releases);
    let release = latest(&entry).unwrap();
    assert_ne!(release.commit, head("HEAD"), "the tag object");
    install(&entry, &release).unwrap();
    assert_eq!(installed("tools").unwrap().commit, head("HEAD"));

    // A branch that moves between the check and the clone.
    let entry = up.entry(&["one"], Track::Branch(Some("main".into())));
    let release = latest(&entry).unwrap();
    write(&up.repo, "one/SKILL.md", &skill_md("one", "moved"));
    up.commit(None);
    install(&entry, &release).unwrap();
    let have = installed("tools").unwrap();
    assert_eq!(have.commit, head("HEAD"), "what was checked out");
    assert_eq!(have.version, head("HEAD")[..7]);
    assert!(
        !is_newer(&entry.track, &latest(&entry).unwrap(), &have),
        "the installed content isn't offered again"
    );
}
