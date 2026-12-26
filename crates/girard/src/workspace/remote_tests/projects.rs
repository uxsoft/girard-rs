//! Projects created and cloned from a device, against repositories in a
//! temporary folder: `gh` is a script, and git finds github.com there.

use std::path::{Path, PathBuf};

use remote_protocol::rpc::{JobState, NewRepo, ProjectJob, ProjectOptions};

use super::*;
use crate::{git::git, github};

/// The computer's GitHub and projects folder.
struct GitHub {
    _temp: tempfile::TempDir,
    root: PathBuf,
}

impl GitHub {
    /// Signed in as `me` of the organization `acme`, whose `acme/site` has a
    /// commit; `me/app` can be created.
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        std::fs::write(
            root.join("gh"),
            r#"#!/bin/sh
dir=$(dirname "$0")
case "$*" in
  "auth status"*) echo '{"hosts":{"github.com":[{"state":"success","active":true,"host":"github.com","login":"me"}]}}' ;;
  "auth token"*) [ -e "$dir/hang" ] && exec sleep 60; echo test-token ;;
  *POST*) if [ -e "$dir/refuse" ]; then echo "name already exists (HTTP 422)" >&2; exit 1; fi
    echo '{"full_name":"me/app","private":true,"clone_url":"https://github.com/me/app.git"}' ;;
  *user/orgs*) echo '[[{"login":"acme"}]]' ;;
  *user/repos*) echo '[[{"full_name":"acme/site","description":"Website","private":true},{"full_name":"me/dots"}]]' ;;
esac
"#,
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        let runs = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(root.join("gh"), runs).unwrap();
        std::fs::write(
            root.join("gitconfig"),
            format!(
                "[user]\n\tname = Test\n\temail = t@example.com\n[url \"file://{}/remotes/\"]\n\
                 \tinsteadOf = https://github.com/\n",
                root.display()
            ),
        )
        .unwrap();
        // SAFETY: nextest gives each test a process of its own, and no
        // other thread reads the environment yet.
        unsafe {
            std::env::set_var("GIRARD_GH_PATH", root.join("gh"));
            std::env::set_var("GIT_CONFIG_GLOBAL", root.join("gitconfig"));
        }
        let work = root.join("work");
        github::init_repo(&work).unwrap();
        github::initial_commit(&work, "# site\n").unwrap();
        for owner in ["acme", "me"] {
            std::fs::create_dir_all(root.join("remotes").join(owner)).unwrap();
        }
        git(
            &root,
            &["clone", "-q", "--bare", "work", "remotes/acme/site.git"],
        )
        .unwrap();
        git(&root, &["init", "-q", "--bare", "remotes/me/app.git"]).unwrap();
        Self { _temp: temp, root }
    }

    fn folder(&self) -> PathBuf {
        self.root.join("Code")
    }

    fn set(&self, flag: &str) {
        std::fs::write(self.root.join(flag), "").unwrap();
    }
}

impl Rig {
    fn with_projects_in(&mut self, folder: PathBuf) {
        let workspace = self.workspace.clone();
        self.cx
            .update(|cx| workspace.update(cx, |w, _| w.settings.clone_dir = Some(folder)));
    }

    fn job(&mut self, ix: usize, call: Call) -> ProjectJob {
        let Reply::ProjectJob { job } = self.ok(ix, call) else {
            panic!("expected a job");
        };
        assert!(matches!(job.state, JobState::Running { .. }), "{job:?}");
        job
    }

    /// Waits for device `ix` to hear how `job` ended.
    fn ended(&mut self, ix: usize, job: &ProjectJob) -> JobState {
        self.event(ix, "the job to end", |e| match e {
            rpc::Event::ProjectJob { job: j }
                if j.id == job.id && !matches!(j.state, JobState::Running { .. }) =>
            {
                Some(j.state.clone())
            }
            _ => None,
        })
    }

    fn options(&mut self, ix: usize) -> ProjectOptions {
        let Reply::ProjectOptions(options) = self.ok(ix, Call::ProjectOptions) else {
            panic!("expected options");
        };
        options
    }

    fn project_at(&mut self, path: &Path) -> Option<String> {
        let workspace = self.workspace.clone();
        self.cx.update(|cx| {
            let projects = &workspace.read(cx).projects;
            let found = projects.iter().find(|p| p.path == path);
            found.map(|p| p.id.clone())
        })
    }
}

fn create(name: &str, owner: Option<&str>) -> Call {
    Call::ProjectCreate {
        name: name.into(),
        github: owner.map(|owner| NewRepo {
            owner: owner.into(),
            private: true,
        }),
    }
}

fn clone(repo: &str) -> Call {
    Call::ProjectClone {
        account: "me".into(),
        repo: repo.into(),
    }
}

fn done(state: JobState) -> String {
    match state {
        JobState::Done {
            project_id,
            warning: None,
        } => project_id,
        other => panic!("expected it done, got {other:?}"),
    }
}

fn failed(state: JobState) -> String {
    match state {
        JobState::Failed { message } => message,
        other => panic!("expected it failed, got {other:?}"),
    }
}

#[::core::prelude::v1::test]
fn a_device_creates_a_project_and_the_desktop_stays_where_it_was() {
    let hub = GitHub::new();
    let seed = Seed::new();
    let open = seed.session("Open", vec![user("Hi")]);
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.with_projects_in(hub.folder());
    let shown = rig.session(&open);
    let workspace = rig.workspace.clone();
    rig.cx.update(|cx| {
        workspace.update(cx, |w, cx| {
            w.show_pane(main_view::MainPane::Session(shown.clone()), cx)
        })
    });
    let d = rig.connect(&phone, 1);

    for bad in ["", "two words", "..", "../up", "a/b"] {
        assert_eq!(rig.error(d, create(bad, None)), ErrorCode::Invalid, "{bad}");
    }
    let job = rig.job(d, create(" notes ", None));
    assert_eq!(job.name, "notes");
    let project = done(rig.ended(d, &job));
    let dir = hub.folder().join("notes");
    assert_eq!(rig.project_at(&dir), Some(project.clone()));
    assert!(git(&dir, &["log", "--oneline"]).is_ok());
    // A device finds it with its Orchestrator.
    let Reply::Projects { projects } = rig.ok(d, Call::ProjectsList) else {
        panic!("expected projects");
    };
    let listed = projects.iter().find(|p| p.id == project).unwrap();
    assert!(listed.orchestrator_session_id.is_some());
    rig.cx.update(|cx| {
        let active = workspace.read(cx).active.clone();
        assert_eq!(active.map(|s| s.entity_id()), Some(shown.entity_id()));
    });
    let activity = rig.activity();
    assert!(activity.contains(&format!("Created a project · {IPHONE}")));

    // Its name is taken now, and what's there stays.
    assert_eq!(rig.error(d, create("notes", None)), ErrorCode::Conflict);
    assert!(dir.join("README.md").is_file());
}

#[::core::prelude::v1::test]
fn a_device_creates_a_github_repository_and_keeps_the_folder_only_if_it_exists() {
    let hub = GitHub::new();
    let _seed = Seed::new();
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.with_projects_in(hub.folder());
    let d = rig.connect(&phone, 1);

    let options = rig.options(d);
    assert_eq!(options.folder, "Code");
    assert_eq!(options.accounts, ["me"]);
    let owners: Vec<&str> = options.owners.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(owners, ["me", "me/acme"]);

    let job = rig.job(d, create("app", Some("stranger")));
    assert!(failed(rig.ended(d, &job)).contains("stranger"));
    let dir = hub.folder().join("app");
    assert!(!dir.exists(), "a failed project leaves no folder");

    hub.set("refuse");
    let job = rig.job(d, create("app", Some("me")));
    assert!(failed(rig.ended(d, &job)).contains("already exists"));
    assert!(!dir.exists());

    std::fs::remove_file(hub.root.join("refuse")).unwrap();
    let job = rig.job(d, create("app", Some("me")));
    done(rig.ended(d, &job));
    let pushed = git(&hub.root.join("remotes/me/app.git"), &["rev-parse", "main"]).unwrap();
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]).unwrap(), pushed);

    // Created, but the push fails: the project is there, with a warning.
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(hub.root.join("remotes/me/app.git")).unwrap();
    let job = rig.job(d, create("app", Some("me")));
    let JobState::Done {
        warning: Some(warning),
        ..
    } = rig.ended(d, &job)
    else {
        panic!("expected a warning");
    };
    assert!(warning.contains("pushing the first commit failed"));
    assert!(dir.is_dir());
}

#[::core::prelude::v1::test]
fn a_device_searches_and_clones_a_repository() {
    let hub = GitHub::new();
    let _seed = Seed::new();
    let (phone, ipad) = (paired(IPHONE, Role::Full), paired("iPad mini", Role::View));
    let mut rig = Rig::start(&[&phone, &ipad]);
    rig.with_projects_in(hub.folder());
    let d = rig.connect(&phone, 1);
    let watching = rig.connect(&ipad, 2);

    let repos = |query: &str| Call::GithubRepos {
        account: "me".into(),
        query: Some(query.into()),
    };
    for call in [
        Call::ProjectOptions,
        repos(""),
        create("x", None),
        clone("acme/site"),
        Call::ProjectCancel { job_id: "x".into() },
    ] {
        assert_eq!(rig.error(watching, call), ErrorCode::Forbidden);
    }
    let Reply::Repos { repos: found, more } = rig.ok(d, repos("web")) else {
        panic!("expected repositories");
    };
    assert_eq!(
        (found[0].name.as_str(), found.len(), more),
        ("acme/site", 1, false)
    );

    assert_eq!(rig.error(d, clone("acme/../x")), ErrorCode::Invalid);
    let job = rig.job(d, clone("acme/gone"));
    let message = failed(rig.ended(d, &job));
    assert!(!message.is_empty());
    assert!(
        !message.contains(&*hub.folder().to_string_lossy()),
        "no paths: {message}"
    );
    assert!(!hub.folder().join("gone").exists());

    let job = rig.job(d, clone("acme/site"));
    let project = done(rig.ended(d, &job));
    let dir = hub.folder().join("site");
    assert!(dir.join("README.md").is_file());
    assert_eq!(rig.project_at(&dir), Some(project.clone()));

    // Cloned already: the same project. Another one's clone is in the way.
    git(
        &dir,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github.com:acme/site.git",
        ],
    )
    .unwrap();
    let job = rig.job(d, clone("acme/site"));
    assert_eq!(done(rig.ended(d, &job)), project);
    assert_eq!(rig.error(d, clone("me/site")), ErrorCode::Conflict);
    assert!(dir.join("README.md").is_file());
    assert!(
        !rig.devices[watching]
            .inbox
            .iter()
            .any(|m| matches!(m, HostMessage::Event(rpc::Event::ProjectJob { .. }))),
        "a device that only watches hears of no jobs"
    );
}

#[::core::prelude::v1::test]
fn a_device_that_reconnects_finds_its_job_and_cancels_it() {
    let hub = GitHub::new();
    let _seed = Seed::new();
    let phone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&phone]);
    rig.with_projects_in(hub.folder());
    let d = rig.connect(&phone, 1);
    hub.set("hang");
    let job = rig.job(d, clone("acme/site"));
    let dir = hub.folder().join("site");
    assert!(dir.is_dir());
    // Not one to open while it is being written.
    assert_eq!(rig.error(d, clone("acme/site")), ErrorCode::Conflict);

    rig.relay(RelayMessage::Closed { channel: 1 });
    let d = rig.connect(&phone, 5);
    std::fs::remove_file(hub.root.join("hang")).unwrap();
    let jobs = rig.options(d).jobs;
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].id, job.id);
    assert!(matches!(jobs[0].state, JobState::Running { .. }));
    let cancel = Call::ProjectCancel {
        job_id: job.id.clone(),
    };
    assert_eq!(rig.ok(d, cancel.clone()), Reply::Done);
    assert_eq!(failed(rig.ended(d, &job)), "Cancelled.");
    assert!(!dir.exists());
    assert_eq!(rig.project_at(&dir), None);
    assert_eq!(rig.error(d, cancel), ErrorCode::Conflict);
    let unknown = Call::ProjectCancel { job_id: "x".into() };
    assert_eq!(rig.error(d, unknown), ErrorCode::NotFound);

    // Its name is free again.
    let job = rig.job(d, clone("acme/site"));
    done(rig.ended(d, &job));
}
