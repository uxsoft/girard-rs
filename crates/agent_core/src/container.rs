//! Running a command inside a container Girard started for a session.
//!
//! The container mounts every host path a harness uses at the same path, so
//! a command built for the host runs unchanged through `podman exec`; only
//! the program is looked up on the image's `PATH`. Killing the `podman exec`
//! client leaves the process running inside, so [`ExecGuard`] kills it there.

use std::path::PathBuf;

use tokio::process::Command;

/// A running container to run commands in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerExec {
    /// The podman executable.
    pub podman: PathBuf,
    /// The container's name.
    pub container: String,
}

/// Kills, inside the container, the process a wrapped command started,
/// with everything it started in turn, when dropped.
#[derive(Debug)]
pub struct ExecGuard {
    exec: ContainerExec,
    pid_file: String,
}

impl Drop for ExecGuard {
    fn drop(&mut self) {
        let mut kill = std::process::Command::new(&self.exec.podman);
        kill.args(["exec", &self.exec.container, "sh", "-c", KILL_TREE, "sh"])
            .arg(&self.pid_file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Not waited for here: drops happen on the UI thread.
        std::thread::spawn(move || {
            let _ = kill.status();
        });
    }
}

/// Records the shell's pid (the program's, after `exec`), then runs the
/// program with its arguments.
const SHIM: &str = r#"echo $$ > "$GIRARD_EXEC_PID_FILE"; exec "$0" "$@""#;

/// Kills the process in the pid file `$1` and its descendants, children
/// first so none is left to be adopted, then removes the file.
const KILL_TREE: &str = r#"pid=$(cat "$1" 2>/dev/null) || exit 0
rm -f "$1"
tree() {
  for t in /proc/$1/task/*; do
    for c in $(cat "$t/children" 2>/dev/null); do tree "$c"; done
  done
  kill -KILL "$1" 2>/dev/null
}
tree "$pid""#;

impl ContainerExec {
    /// `cmd` as a `podman exec` in the container: the same program (looked
    /// up on the image's `PATH`), arguments, working directory and
    /// explicitly set environment. Values go to the podman client's own
    /// environment and only names onto its command line, so secrets never
    /// show in a process list. Set stdio after wrapping: it isn't carried
    /// over.
    pub fn wrap(&self, cmd: Command, tty: bool) -> (Command, ExecGuard) {
        let std = cmd.as_std();
        let pid_file = format!("/tmp/girard-exec-{}.pid", uuid_like());
        let mut exec = Command::new(&self.podman);
        exec.arg("exec").arg("-i");
        if tty {
            exec.arg("-t");
        }
        if let Some(dir) = std.get_current_dir() {
            exec.arg("-w").arg(dir);
        }
        // Not a secret: it may show on the command line.
        exec.arg("-e")
            .arg(format!("GIRARD_EXEC_PID_FILE={pid_file}"));
        for (key, value) in std.get_envs() {
            if let Some(value) = value {
                exec.arg("-e").arg(key);
                exec.env(key, value);
            }
        }
        exec.arg(&self.container)
            .args(["sh", "-c", SHIM])
            .arg(std.get_program())
            .args(std.get_args())
            .kill_on_drop(true);
        let guard = ExecGuard {
            exec: self.clone(),
            pid_file,
        };
        (exec, guard)
    }
}

/// A name unique enough for a pid file: time and a counter.
fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!(
        "{}-{nanos:x}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exec() -> ContainerExec {
        ContainerExec {
            podman: PathBuf::from("/usr/bin/podman"),
            container: "girard-s1".into(),
        }
    }

    #[test]
    fn wraps_commands_in_podman_exec() {
        let mut cmd = Command::new("claude");
        cmd.args(["--model", "opus"])
            .current_dir("/work/tree")
            .env("ANTHROPIC_AUTH_TOKEN", "secret")
            .env_remove("ANTHROPIC_API_KEY");
        let (wrapped, guard) = exec().wrap(cmd, false);
        let std = wrapped.as_std();
        assert_eq!(std.get_program(), "/usr/bin/podman");
        let args: Vec<String> = std
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            [
                "exec",
                "-i",
                "-w",
                "/work/tree",
                "-e",
                &format!("GIRARD_EXEC_PID_FILE={}", guard.pid_file),
                "-e",
                "ANTHROPIC_AUTH_TOKEN",
                "girard-s1",
                "sh",
                "-c",
                SHIM,
                "claude",
                "--model",
                "opus"
            ]
        );
        assert!(!args.iter().any(|a| a.contains("secret")));
        let envs: Vec<_> = std.get_envs().collect();
        assert!(envs.contains(&(
            std::ffi::OsStr::new("ANTHROPIC_AUTH_TOKEN"),
            Some(std::ffi::OsStr::new("secret"))
        )));
        assert!(guard.pid_file.starts_with("/tmp/girard-exec-"));
        // The guard's kill needs a container; there is none here.
        std::mem::forget(guard);
    }

    #[test]
    fn terminals_get_a_tty() {
        let (wrapped, guard) = exec().wrap(Command::new("bash"), true);
        let args: Vec<_> = wrapped.as_std().get_args().take(3).collect();
        assert_eq!(args, ["exec", "-i", "-t"]);
        std::mem::forget(guard);
    }
}
