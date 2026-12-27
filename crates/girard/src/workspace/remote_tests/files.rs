//! What a device sees of a session's files, and of the servers it runs.

use super::*;
use crate::git::git;
use remote_protocol::rpc::{Event, FileStatus};
use std::path::Path;

fn write(dir: &Path, path: &str, data: impl AsRef<[u8]>) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, data).unwrap();
}

fn repository(dir: &Path) {
    write(dir, ".gitignore", ".env\nout/\n");
    write(dir, "README.md", "# Hi\n");
    write(dir, "docs/export.md", "old\n");
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@example.com"],
        &["config", "user.name", "T"],
        &["config", "commit.gpgsign", "false"],
        &["add", "-A"],
        &["commit", "-qm", "Work"],
    ] {
        git(dir, args).unwrap_or_else(|e| panic!("git {args:?}: {e:#}"));
    }
    write(dir, "docs/export.md", "new\n");
    write(dir, "reports/benchmark.html", "<h1>Fast</h1>");
    write(dir, ".env", "KEY=secret");
    write(dir, "out/log.txt", "built");
}

struct Files<'a> {
    rig: &'a mut Rig,
    device: usize,
    session: String,
}

impl Files<'_> {
    fn list(&mut self, path: &str) -> Vec<(String, bool, Option<FileStatus>, u32)> {
        let (session_id, path) = (self.session.clone(), path.to_string());
        match self
            .rig
            .ok(self.device, Call::FilesList { session_id, path })
        {
            Reply::Files { entries, .. } => entries
                .into_iter()
                .map(|e| (e.path, e.dir, e.status, e.changed))
                .collect(),
            other => panic!("expected files, got {other:?}"),
        }
    }

    fn call(&self, path: &str, exact: bool) -> Call {
        Call::FileRead {
            session_id: self.session.clone(),
            path: path.into(),
            exact,
        }
    }

    /// The path, type and bytes of the file `path` names.
    fn read(&mut self, path: &str) -> (String, String, Vec<u8>) {
        match self.rig.ok(self.device, self.call(path, false)) {
            Reply::File { name, mime, data } => (name, mime, data),
            other => panic!("expected a file, got {other:?}"),
        }
    }

    fn refused(&mut self, path: &str, exact: bool) -> ErrorCode {
        self.rig.error(self.device, self.call(path, exact))
    }
}

#[::core::prelude::v1::test]
fn a_watching_device_reads_files_but_nothing_ignored() {
    let seed = Seed::new();
    let dir = seed.project.path.clone();
    repository(&dir);
    let outside = dir.with_file_name("outside.txt");
    std::fs::write(&outside, "secret").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, dir.join("escape.txt")).unwrap();
        std::os::unix::fs::symlink(dir.join(".env"), dir.join("settings.txt")).unwrap();
        std::os::unix::fs::symlink(dir.join("README.md"), dir.join("same.md")).unwrap();
    }
    let session = seed.session("Chat", vec![user("Hi")]);
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&ipad]);
    let device = rig.connect(&ipad, 1);
    let mut files = Files {
        rig: &mut rig,
        device,
        session: session.clone(),
    };

    let root = files.list("");
    let folders: Vec<_> = root.iter().filter(|e| e.1).cloned().collect();
    assert_eq!(
        folders,
        [
            ("docs".to_string(), true, None, 1),
            ("reports".to_string(), true, None, 1)
        ]
    );
    let names: Vec<&str> = root.iter().map(|e| e.0.as_str()).collect();
    assert!(names.contains(&"README.md"));
    assert!(!names.contains(&".env") && !names.contains(&"out") && !names.contains(&".git"));
    assert_eq!(
        files.list("docs"),
        [(
            "docs/export.md".to_string(),
            false,
            Some(FileStatus::Modified),
            0
        )]
    );

    // By its path, with a line, whole, and by the end of it.
    let whole = dir.join("docs/export.md");
    for path in [
        "docs/export.md",
        "./docs/export.md:3",
        whole.to_str().unwrap(),
        "export.md",
    ] {
        let read = files.read(path);
        let want = (
            "docs/export.md".to_string(),
            "text/markdown".to_string(),
            b"new\n".to_vec(),
        );
        assert_eq!(read, want, "{path}");
    }
    assert_eq!(files.read("reports/benchmark.html").1, "text/html");
    // Just written: the list read a moment ago doesn't have it.
    write(&dir, "reports/late.ts", "let a = 1");
    assert_eq!(files.read("reports/late.ts").1, "text/plain");

    // A page's own files aren't guessed at.
    assert_eq!(files.refused("export.md", true), ErrorCode::NotFound);
    for path in [
        ".env",
        "out/log.txt",
        ".git/config",
        "docs/../.env",
        "../outside.txt",
        outside.to_str().unwrap(),
        "/etc/passwd",
        "docs",
        "",
    ] {
        assert_eq!(files.refused(path, false), ErrorCode::NotFound, "{path}");
    }
    if cfg!(unix) {
        assert_eq!(files.refused("escape.txt", false), ErrorCode::NotFound);
        assert_eq!(files.refused("settings.txt", false), ErrorCode::NotFound);
        assert_eq!(files.read("same.md").2, b"# Hi\n");
    }
    write(&dir, "big.bin", vec![0; 8 * 1024 * 1024 + 1]);
    assert_eq!(files.refused("big.bin", false), ErrorCode::Unavailable);

    let found = rig.ok(
        device,
        Call::FilesFind {
            session_id: session.clone(),
            query: "bench".into(),
        },
    );
    let Reply::Files { entries, more } = found else {
        panic!("expected files");
    };
    assert_eq!(entries[0].path, "reports/benchmark.html");
    assert_eq!(entries[0].status, Some(FileStatus::Added));
    assert!(!more);

    for call in [
        Call::FilesList {
            session_id: session.clone(),
            path: "out".into(),
        },
        Call::FilesList {
            session_id: "nope".into(),
            path: String::new(),
        },
    ] {
        assert_eq!(rig.error(device, call), ErrorCode::NotFound);
    }
    // Servers are for devices that may act.
    for call in [
        Call::ServersList {
            session_id: session.clone(),
        },
        Call::TunnelOpen {
            session_id: session,
            port: 5173,
        },
    ] {
        assert_eq!(rig.error(device, call), ErrorCode::Forbidden);
    }
}

#[::core::prelude::v1::test]
fn a_folder_without_git_leaves_hidden_files_out() {
    let seed = Seed::new();
    let dir = seed.project.path.clone();
    write(&dir, "notes.md", "a");
    write(&dir, ".env", "KEY=secret");
    let session = seed.session("Chat", vec![user("Hi")]);
    let ipad = paired("iPad mini", Role::View);
    let mut rig = Rig::start(&[&ipad]);
    let device = rig.connect(&ipad, 1);
    let mut files = Files {
        rig: &mut rig,
        device,
        session,
    };
    assert_eq!(files.list(""), [("notes.md".to_string(), false, None, 0)]);
    assert_eq!(files.refused(".env", false), ErrorCode::NotFound);
}

/// A server in a process of its own, stopped when dropped.
struct Server(std::process::Child);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

#[cfg(unix)]
#[::core::prelude::v1::test]
fn a_controlling_device_opens_the_sessions_server() {
    use std::io::BufRead as _;

    let seed = Seed::new();
    let dir = seed.project.path.clone();
    write(&dir, "index.html", "<h1>Hello</h1>");
    let started = std::process::Command::new("python3")
        .args(["-u", "-m", "http.server", "0", "--bind", "127.0.0.1"])
        .current_dir(&dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(mut child) = started else {
        eprintln!("skipped: no python3");
        return;
    };
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let _server = Server(child);
    // "Serving HTTP on 127.0.0.1 port 40123 (http://…"
    let after = line.split(" port ").nth(1).expect("a port");
    let port: u16 = after.split(' ').next().unwrap().parse().unwrap();

    let session = seed.session("Chat", vec![user("Hi")]);
    let iphone = paired(IPHONE, Role::Full);
    let mut rig = Rig::start(&[&iphone]);
    let device = rig.connect(&iphone, 1);
    let Reply::Servers { servers } = rig.ok(
        device,
        Call::ServersList {
            session_id: session.clone(),
        },
    ) else {
        panic!("expected servers");
    };
    assert!(servers.iter().any(|s| s.port == port), "{servers:?}");

    let open = Call::TunnelOpen {
        session_id: session,
        port,
    };
    let Reply::Tunnel { id } = rig.ok(device, open) else {
        panic!("expected a tunnel");
    };
    let data = b"GET / HTTP/1.0\r\n\r\n".to_vec();
    assert_eq!(rig.ok(device, Call::TunnelWrite { id, data }), Reply::Done);
    let mut page = Vec::new();
    rig.pump_until("the page", |rig| {
        let mut closed = false;
        rig.devices[device].inbox.retain(|message| match message {
            HostMessage::Event(Event::TunnelData { data, .. }) => {
                page.extend_from_slice(data);
                false
            }
            HostMessage::Event(Event::TunnelClosed { .. }) => {
                closed = true;
                false
            }
            _ => true,
        });
        closed
    });
    let page = String::from_utf8(page).unwrap();
    assert!(page.ends_with("<h1>Hello</h1>"), "{page}");
    assert_eq!(rig.ok(device, Call::TunnelClose { id }), Reply::Done);
    let late = Call::TunnelWrite { id, data: vec![1] };
    assert_eq!(rig.error(device, late), ErrorCode::NotFound);
    let opened = rig.cx.update(|cx| {
        let hub = remote::hub(cx);
        let activity = hub.read(cx).activity().to_vec();
        activity
            .iter()
            .filter(|e| e.what == "Opened a local server")
            .count()
    });
    assert_eq!(opened, 1);
}
