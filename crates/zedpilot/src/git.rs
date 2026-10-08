//! Shared non-interactive Git process execution.
use anyhow::{Context as _, Result};
use std::{
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Commands never prompt invisibly. Capture output to a temporary file to avoid
/// pipe-buffer deadlocks, and kill stalled credential helpers or remote operations.
pub(crate) fn git(path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let executable =
        claude_harness::find_tool("git", "ZEDPILOT_GIT_PATH").context("git not found")?;
    let output_path = std::env::temp_dir().join(format!("wisp-git-{}", uuid::Uuid::new_v4()));
    let output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&output_path)?;
    let mut child = Command::new(executable)
        .current_dir(path)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(output))
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(45);
    let result = loop {
        if let Some(status) = child.try_wait()? {
            let bytes = std::fs::read(&output_path)?;
            break if status.success() {
                Ok(bytes)
            } else {
                Err(anyhow::anyhow!(
                    "git {}: {}",
                    args[0],
                    String::from_utf8_lossy(&bytes).trim()
                ))
            };
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break Err(anyhow::anyhow!("git {} timed out", args[0]));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = std::fs::remove_file(output_path);
    result
}
