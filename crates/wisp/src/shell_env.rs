//! Loads the login shell's environment when launched from the Dock or an app
//! launcher. Those start the app with a bare PATH, so npm-based CLIs can't
//! find `node` and agents' shell commands miss the user's tools.

use std::ffi::OsString;

#[cfg(unix)]
/// Printed before `env -0`, so anything the shell's startup files print is
/// skipped.
const MARKER: &[u8] = b"\0WISP_ENV\0";

#[cfg(unix)]
/// Variables that describe the probe shell, not the user's environment.
const SKIPPED: &[&str] = &["PWD", "OLDPWD", "SHLVL", "_"];

/// Must run before any other thread starts: it changes the process
/// environment.
#[cfg(unix)]
pub fn load_login_env() {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        tracing::debug!("started from a terminal; keeping its environment");
        return;
    }
    match read_login_env() {
        Ok(vars) => {
            tracing::info!("loaded {} variables from the login shell", vars.len());
            for (key, value) in vars {
                // SAFETY: called first thing in `main`, before any other
                // thread exists that could read the environment.
                unsafe { std::env::set_var(key, value) };
            }
        }
        Err(err) => tracing::warn!("login shell environment: {err:#}"),
    }
}

#[cfg(not(unix))]
pub fn load_login_env() {}

#[cfg(unix)]
fn read_login_env() -> anyhow::Result<Vec<(OsString, OsString)>> {
    use anyhow::Context as _;
    use std::{
        io::Read as _,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };

    const TIMEOUT: Duration = Duration::from_secs(5);
    let fallback = if cfg!(target_os = "macos") {
        "/bin/zsh"
    } else {
        "/bin/bash"
    };
    let shell = std::env::var_os("SHELL")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.into());
    let mut cmd = Command::new(&shell);
    cmd.args(["-l", "-i", "-c", r"printf '\0WISP_ENV\0'; /usr/bin/env -0"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(home) = std::env::var_os("HOME") {
        cmd.current_dir(home);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {}", shell.to_string_lossy()))?;
    let mut stdout = child.stdout.take().context("no stdout")?;
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        stdout.read_to_end(&mut out).map(|_| out)
    });
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > TIMEOUT {
            child.kill().ok();
            child.wait().ok();
            anyhow::bail!("{} timed out", shell.to_string_lossy());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // Joined before returning, so no other thread is left once `set_var` runs.
    let out = reader
        .join()
        .map_err(|_| anyhow::anyhow!("reader panicked"))??;
    let vars = parse_env(&out);
    if vars.is_empty() {
        anyhow::bail!(
            "{} printed no environment ({status})",
            shell.to_string_lossy()
        );
    }
    Ok(vars)
}

#[cfg(unix)]
/// Parses `env -0` output that follows [`MARKER`].
fn parse_env(out: &[u8]) -> Vec<(OsString, OsString)> {
    use std::os::unix::ffi::OsStrExt as _;
    let Some(start) = out.windows(MARKER.len()).position(|w| w == MARKER) else {
        return Vec::new();
    };
    out[start + MARKER.len()..]
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let eq = entry.iter().position(|&b| b == b'=')?;
            let (key, value) = (&entry[..eq], &entry[eq + 1..]);
            if key.is_empty() || SKIPPED.iter().any(|s| s.as_bytes() == key) {
                return None;
            }
            Some((
                std::ffi::OsStr::from_bytes(key).to_owned(),
                std::ffi::OsStr::from_bytes(value).to_owned(),
            ))
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn pairs(out: &[u8]) -> Vec<(String, String)> {
        parse_env(out)
            .into_iter()
            .map(|(k, v)| (k.into_string().unwrap(), v.into_string().unwrap()))
            .collect()
    }

    #[test]
    fn skips_output_before_the_marker() {
        let out = b"Welcome!\nPATH=/wrong\n\0WISP_ENV\0PATH=/usr/bin:/opt/bin\0HOME=/h\0";
        assert_eq!(
            pairs(out),
            [
                ("PATH".into(), "/usr/bin:/opt/bin".into()),
                ("HOME".into(), "/h".into())
            ]
        );
    }

    #[test]
    fn keeps_equals_signs_and_newlines_in_values() {
        let out = b"\0WISP_ENV\0OPTS=a=b\0MULTI=one\ntwo\0";
        assert_eq!(
            pairs(out),
            [
                ("OPTS".into(), "a=b".into()),
                ("MULTI".into(), "one\ntwo".into())
            ]
        );
    }

    #[test]
    fn drops_probe_shell_variables() {
        let out = b"\0WISP_ENV\0PWD=/h\0OLDPWD=/\0SHLVL=2\0_=/usr/bin/env\0EDITOR=vi\0";
        assert_eq!(pairs(out), [("EDITOR".into(), "vi".into())]);
    }

    #[test]
    fn no_marker_means_nothing() {
        assert!(parse_env(b"PATH=/usr/bin\0").is_empty());
    }
}
