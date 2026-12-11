//! Plan mode's sandbox: commands may read anything but write only to the
//! session's own folder and the temporary folders, so planning can explore
//! (build, test, look around) without changing the project. Linux uses
//! Landlock, macOS a Seatbelt profile. Where neither works (an old kernel,
//! a command run in a container) plan mode allows only commands that read.

use std::path::PathBuf;

use crate::tools::Env;

/// The folders plan-mode commands may write to: the session's own and the
/// temporary folders, unless the project is inside one of them.
fn writable(env: &Env) -> Vec<PathBuf> {
    let cwd = env.cwd.canonicalize().unwrap_or_else(|_| env.cwd.clone());
    let mut dirs = vec![
        env.session_dir.clone(),
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
        PathBuf::from("/dev"),
    ];
    dirs.retain(|d| d.exists());
    dirs.retain(|d| {
        let d = d.canonicalize().unwrap_or_else(|_| d.clone());
        !cwd.starts_with(&d)
    });
    dirs
}

/// Whether commands can run sandboxed here.
pub fn available(env: &Env) -> bool {
    env.container.is_none() && imp::available()
}

/// Makes `cmd` (not yet wrapped for a container) run read-only but for the
/// session's folder and the temporary folders.
pub fn read_only(
    cmd: &mut tokio::process::Command,
    env: &Env,
    in_container: bool,
) -> std::io::Result<()> {
    if in_container || !imp::available() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "commands can't be sandboxed here",
        ));
    }
    imp::restrict(cmd, &writable(env))
}

#[cfg(target_os = "linux")]
mod imp {
    use std::path::PathBuf;

    use landlock::{
        ABI, Access, AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr, RulesetCreatedAttr,
        RulesetStatus, path_beneath_rules,
    };

    /// The Landlock ABIs tried, newest first. V3 (Linux 6.2) is the oldest
    /// that can refuse truncating a file; with an older one a sandboxed
    /// command could still empty the project's files, so there is no
    /// sandbox at all and Plan mode runs only commands that read.
    const ABIS: [ABI; 3] = [ABI::V6, ABI::V5, ABI::V3];

    /// The newest ABI the kernel fully enforces, tried in a thread of its
    /// own: a ruleset restricts the thread that applies it.
    fn abi() -> Option<ABI> {
        static ABI_FOUND: std::sync::OnceLock<Option<ABI>> = std::sync::OnceLock::new();
        *ABI_FOUND.get_or_init(|| {
            ABIS.into_iter().find(|abi| {
                let abi = *abi;
                std::thread::spawn(move || {
                    Ruleset::default()
                        .set_compatibility(CompatLevel::HardRequirement)
                        .handle_access(AccessFs::from_all(abi))
                        .and_then(|r| r.create())
                        .and_then(|r| r.restrict_self())
                        .is_ok_and(|s| s.ruleset == RulesetStatus::FullyEnforced)
                })
                .join()
                .unwrap_or(false)
            })
        })
    }

    pub fn available() -> bool {
        abi().is_some()
    }

    pub fn restrict(
        cmd: &mut tokio::process::Command,
        writable: &[PathBuf],
    ) -> std::io::Result<()> {
        let to_io = |e: landlock::RulesetError| std::io::Error::other(e.to_string());
        let Some(abi) = abi() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "this kernel's Landlock can't refuse truncating files",
            ));
        };
        // Built before the fork: the child only applies it.
        let ruleset = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(AccessFs::from_all(abi))
            .map_err(to_io)?
            .create()
            .map_err(to_io)?
            .add_rules(path_beneath_rules(["/"], AccessFs::from_read(abi)))
            .map_err(to_io)?
            .add_rules(path_beneath_rules(writable, AccessFs::from_all(abi)))
            .map_err(to_io)?;
        let mut ruleset = Some(ruleset);
        // SAFETY: the closure makes only the prctl and landlock syscalls
        // `restrict_self` wraps; nothing it does allocates on success.
        unsafe {
            cmd.pre_exec(move || {
                if let Some(ruleset) = ruleset.take() {
                    ruleset
                        .restrict_self()
                        .map_err(|_| std::io::Error::from_raw_os_error(libc::EPERM))?;
                }
                Ok(())
            });
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::PathBuf;

    const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

    pub fn available() -> bool {
        std::path::Path::new(SANDBOX_EXEC).exists()
    }

    /// A Seatbelt profile allowing everything but writes outside `writable`.
    fn profile(writable: &[PathBuf]) -> String {
        let mut p =
            String::from("(version 1)\n(allow default)\n(deny file-write*)\n(allow file-write*");
        for dir in writable {
            let dir = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            p.push_str(&format!(" (subpath {:?})", dir.display().to_string()));
        }
        p.push_str(")\n");
        p
    }

    /// Runs `cmd` under `sandbox-exec` with the profile.
    pub fn restrict(
        cmd: &mut tokio::process::Command,
        writable: &[PathBuf],
    ) -> std::io::Result<()> {
        let std = cmd.as_std();
        let mut wrapped = tokio::process::Command::new(SANDBOX_EXEC);
        wrapped
            .arg("-p")
            .arg(profile(writable))
            .arg(std.get_program())
            .args(std.get_args());
        if let Some(dir) = std.get_current_dir() {
            wrapped.current_dir(dir);
        }
        for (key, value) in std.get_envs() {
            match value {
                Some(value) => wrapped.env(key, value),
                None => wrapped.env_remove(key),
            };
        }
        *cmd = wrapped;
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod imp {
    use std::path::PathBuf;

    pub fn available() -> bool {
        false
    }

    pub fn restrict(_: &mut tokio::process::Command, _: &[PathBuf]) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no sandbox",
        ))
    }
}
