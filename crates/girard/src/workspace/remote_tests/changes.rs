//! What a device sees of code changes and the agent's task list.

use super::*;
use crate::git::git;
use remote_protocol::rpc::{ChangedFile, Changes, FileDiff, FileStatus, LineKind, TaskProgress};

fn run(dir: &std::path::Path, args: &[&str]) {
    git(dir, args).unwrap_or_else(|e| panic!("git {args:?}: {e:#}"));
}

fn init(dir: &std::path::Path) {
    std::fs::create_dir_all(dir).unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "T"],
        &["config", "commit.gpgsign", "false"],
    ] {
        run(dir, args);
    }
}

fn commit(dir: &std::path::Path) {
    run(dir, &["add", "-A"]);
    run(dir, &["commit", "-qm", "Work"]);
}

fn lines(range: std::ops::Range<usize>) -> String {
    range.map(|n| format!("line {n}\n")).collect()
}

fn edit(request_id: &str, input: serde_json::Value) -> ChatItem {
    ChatItem::Permission {
        request_id: request_id.into(),
        tool_name: "Edit".into(),
        input,
        reason: None,
        suggestions: serde_json::Value::Null,
        mcp_server: None,
        decision: Decision::Pending,
    }
}

impl Rig {
    fn changes(&mut self, ix: usize, id: &str) -> Changes {
        match self.ok(
            ix,
            Call::SessionChanges {
                session_id: id.into(),
            },
        ) {
            Reply::Changes(changes) => changes,
            other => panic!("expected changes, got {other:?}"),
        }
    }

    fn diffs(&mut self, ix: usize, call: Call) -> Vec<FileDiff> {
        match self.ok(ix, call) {
            Reply::Diffs { files } => files,
            other => panic!("expected diffs, got {other:?}"),
        }
    }
}

#[::core::prelude::v1::test]
fn a_device_reads_a_tickets_branch_and_nothing_else() {
    let seed = Seed::new();
    let dir = seed.project.path.clone();
    init(&dir);
    std::fs::write(dir.join("kept.txt"), lines(0..5)).unwrap();
    std::fs::write(dir.join("old.txt"), lines(0..30)).unwrap();
    commit(&dir);

    // A ticket's worktree with a commit, and work not committed yet.
    let worktree = dir.with_file_name("worktree");
    run(
        &dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work",
            worktree.to_str().unwrap(),
        ],
    );
    run(&worktree, &["mv", "old.txt", "new.txt"]);
    std::fs::write(worktree.join("logo.bin"), [0u8, 1, 2, 0]).unwrap();
    commit(&worktree);
    std::fs::write(worktree.join("kept.txt"), "line 0\nchanged\n").unwrap();
    std::fs::write(worktree.join("long.txt"), lines(0..2_500)).unwrap();
    let mut ticket = seed.ticket("Work", Stage::InProgress);
    ticket.worktree = worktree.clone();
    ticket.target = Some("main".into());
    ticket.save().unwrap();
    let mut record = store::SessionRecord::new(&seed.project, setup());
    record.id = ticket.session_id.clone();
    record.cwd = worktree.clone();
    store::save_session(&record).unwrap();
    let plain = seed.session("Chat", vec![user("Hi")]);
    std::fs::write(dir.join("kept.txt"), lines(0..6)).unwrap();

    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&ipad]);
    let d = rig.connect(&ipad, 1);
    let changes = rig.changes(d, &ticket.session_id);
    assert_eq!(changes.target.as_deref(), Some("main"));
    let file = |path: &str, status, added, removed| ChangedFile {
        path: path.into(),
        old_path: None,
        status,
        added,
        removed,
        binary: false,
    };
    let mut files = changes.files.clone();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(
        files,
        [
            file("kept.txt", FileStatus::Modified, 1, 4),
            ChangedFile {
                binary: true,
                ..file("logo.bin", FileStatus::Added, 0, 0)
            },
            file("long.txt", FileStatus::Added, 2_500, 0),
            ChangedFile {
                old_path: Some("old.txt".into()),
                ..file("new.txt", FileStatus::Renamed, 0, 0)
            },
        ]
    );

    let diff = |path: &str, all| Call::SessionDiff {
        session_id: ticket.session_id.clone(),
        path: path.into(),
        all,
    };
    let kept = rig.diffs(d, diff("kept.txt", false));
    let shown: Vec<_> = kept[0].hunks[0]
        .lines
        .iter()
        .map(|l| (l.kind, l.old, l.new, l.text.as_str()))
        .collect();
    assert_eq!(shown[0], (LineKind::Context, Some(1), Some(1), "line 0"));
    assert_eq!(shown[1], (LineKind::Removed, Some(2), None, "line 1"));
    assert_eq!(shown[5], (LineKind::Added, None, Some(2), "changed"));

    // The first lines, then as many as are ever sent.
    for (all, count) in [(false, 40), (true, 2_000)] {
        let long = &rig.diffs(d, diff("long.txt", all))[0];
        let sent: usize = long.hunks.iter().map(|h| h.lines.len()).sum();
        assert_eq!((sent, long.hidden), (count, 2_500 - count as u32));
        assert_eq!(long.file.added, 2_500);
    }

    // Only what the listing has: not another file of the checkout, nor one
    // beside it.
    let secret = worktree.with_file_name("secret.txt");
    std::fs::write(&secret, "secret").unwrap();
    for path in [
        "old.txt",
        "../secret.txt",
        ".git",
        secret.to_str().unwrap(),
        worktree.join("kept.txt").to_str().unwrap(),
    ] {
        assert_eq!(
            rig.error(d, diff(path, false)),
            ErrorCode::NotFound,
            "{path}"
        );
    }
    let told = serde_json::to_string(&(&changes, &kept)).unwrap();
    assert!(!told.contains(dir.parent().unwrap().to_str().unwrap()));

    // Any other session: what isn't committed.
    let changes = rig.changes(d, &plain);
    assert_eq!(changes.target, None);
    assert_eq!(
        changes.files,
        [file("kept.txt", FileStatus::Modified, 1, 0)]
    );

    // A folder that is gone changed nothing.
    std::fs::remove_dir_all(&worktree).unwrap();
    assert_eq!(rig.changes(d, &ticket.session_id).files, []);
}

#[::core::prelude::v1::test]
fn a_device_reads_what_an_edit_would_change() {
    let seed = Seed::new();
    let dir = seed.project.path.clone();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), lines(0..20)).unwrap();
    let id = seed.session("Edits", vec![user("Go")]);
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&ipad]);
    let d = rig.connect(&ipad, 1);
    // They come in while Girard runs: cards read back from disk are over.
    let session = rig.session(&id);
    let input = json!({
        "file_path": dir.join("a.txt"),
        "old_string": "line 9\n",
        "new_string": "nine\nand a half\n",
    });
    rig.arrives_one(&session, edit("e1", input));
    rig.arrives_one(&session, permission("p1"));
    let Reply::Snapshot(snapshot) = rig.ok(
        d,
        Call::SessionSubscribe {
            session_id: id.clone(),
            from_ix: None,
            limit: None,
        },
    ) else {
        panic!("expected a snapshot");
    };
    let files = |item: &RemoteItem| match item {
        RemoteItem::Permission { files, .. } => files.clone(),
        other => panic!("expected a permission, got {other:?}"),
    };
    assert_eq!(files(&snapshot.items[1]), ["a.txt"]);
    assert_eq!(files(&snapshot.items[2]), [""; 0]);

    let item = |ix| Call::ItemDiff {
        session_id: id.clone(),
        ix,
        all: false,
    };
    let diffs = rig.diffs(d, item(1));
    assert_eq!(diffs.len(), 1);
    let (file, hunk) = (&diffs[0].file, &diffs[0].hunks[0]);
    assert_eq!(
        (file.path.as_str(), file.added, file.removed),
        ("a.txt", 2, 1)
    );
    let first = hunk.lines.iter().find(|l| l.kind == LineKind::Removed);
    assert_eq!(first.and_then(|l| l.old), Some(10));
    for ix in [0, 2, 99] {
        assert_eq!(rig.error(d, item(ix)), ErrorCode::NotFound, "{ix}");
    }
}

#[::core::prelude::v1::test]
fn a_device_follows_the_agents_task_list() {
    let seed = Seed::new();
    let id = seed.session("Tasks", vec![user("Go")]);
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&ipad]);
    let d = rig.connect(&ipad, 1);
    let tasks = Call::SessionTasks {
        session_id: id.clone(),
    };
    assert_eq!(rig.ok(d, tasks.clone()), Reply::Tasks { tasks: vec![] });

    let session = rig.session(&id);
    let progress = |rig: &mut Rig, statuses: [&str; 2]| {
        let todos = ["Read the code", "Run the tests"]
            .iter()
            .zip(["Reading the code", "Running the tests"])
            .zip(statuses)
            .map(|((content, active), status)| {
                json!({"content": content, "activeForm": active, "status": status})
            })
            .collect::<Vec<_>>();
        rig.arrives_one(
            &session,
            ChatItem::Tool {
                id: statuses.concat(),
                name: "TodoWrite".into(),
                input: json!({ "todos": todos }),
                result: Some("Updated".into()),
                images: Vec::new(),
                is_error: false,
                nested: false,
                edit: None,
            },
        );
        let done = statuses.iter().filter(|s| **s == "completed").count() as u32;
        rig.event(d, "the task count", |event| match event {
            rpc::Event::SessionChanged { session } if session.id == id => {
                session.tasks.clone().filter(|t| t.done == done)
            }
            _ => None,
        })
    };
    assert_eq!(
        progress(&mut rig, ["in_progress", "pending"]),
        TaskProgress {
            done: 0,
            total: 2,
            step: Some("Reading the code".into())
        }
    );
    assert_eq!(
        progress(&mut rig, ["completed", "pending"]).step.as_deref(),
        Some("Next: Run the tests")
    );
    let Reply::Tasks { tasks } = rig.ok(d, tasks) else {
        panic!("expected tasks");
    };
    let told: Vec<_> = tasks.iter().map(|t| (t.text.as_str(), t.status)).collect();
    assert_eq!(
        told,
        [
            ("Read the code", rpc::TaskStatus::Completed),
            ("Run the tests", rpc::TaskStatus::Pending)
        ]
    );
}

impl Rig {
    fn arrives_one(&mut self, session: &Entity<Session>, item: ChatItem) {
        self.cx.update(|cx| {
            session.update(cx, |s, cx| {
                s.ensure_transcript(cx);
                s.preview_arrive(item, cx);
            })
        });
    }
}
