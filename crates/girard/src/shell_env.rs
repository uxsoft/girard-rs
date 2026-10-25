//! Loads the login shell's environment when launched from the Dock or an app
//! launcher. Those start the app with a bare PATH, so npm-based CLIs can't
//! find `node` and agents' shell commands miss the user's tools.

use std::ffi::OsString;

#[cfg(unix)]
/// Printed before `env -0`, so anything the shell's startup files print is
/// skipped.
const MARKER: &[u8] = b"\0GIRARD_ENV\0";

#[cfg(unix)]
/// Variables that describe the probe shell, not the user's environment.
const SKIPPED: &[&str] = &["PWD", "OLDPWD", "SHLVL", "_"];

/// Must run before any other thread starts: it changes the process
/// environment.
///
/// Starting a login shell can take seconds with heavy startup files, so the
/// environment found last time is used when there is one, and
/// [`refresh_in_background`] probes again for the next launch.
#[cfg(unix)]
pub fn load_login_env() {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        tracing::debug!("started from a terminal; keeping its environment");
        return;
    }
    let cache = cache_path();
    let cached = std::fs::read(&cache)
        .ok()
        .map(|out| parse_env(&out))
        .filter(|vars| !vars.is_empty());
    let vars = match cached {
        Some(vars) => {
            // Probed again later from the environment the app started with,
            // so the shell's additions don't pile up launch after launch.
            let _ = ORIGINAL.set(std::env::vars_os().collect());
            vars
        }
        None => match probe(None).and_then(|out| {
            write_cache(&cache, &out);
            vars_of(&out)
        }) {
            Ok(vars) => vars,
            Err(err) => {
                tracing::warn!("login shell environment: {err:#}");
                return;
            }
        },
    };
    tracing::info!("loaded {} variables from the login shell", vars.len());
    for (key, value) in vars {
        // SAFETY: called first thing in `main`, before any other
        // thread exists that could read the environment.
        unsafe { std::env::set_var(key, value) };
    }
}

#[cfg(not(unix))]
pub fn load_login_env() {}

/// Probes the login shell again when [`load_login_env`] used the cached
/// environment, saving it for the next launch; this process keeps the
/// cached one.
#[cfg(unix)]
pub fn refresh_in_background() {
    let Some(original) = ORIGINAL.get() else {
        return;
    };
    let cache = cache_path();
    std::thread::Builder::new()
        .name("girard-login-env".into())
        .spawn(move || {
            match probe(Some(original)).and_then(|out| {
                vars_of(&out)?;
                Ok(out)
            }) {
                Ok(out) => write_cache(&cache, &out),
                Err(err) => tracing::warn!("login shell environment: {err:#}"),
            }
        })
        .ok();
}

#[cfg(not(unix))]
pub fn refresh_in_background() {}

/// The environment the app started with, when the cached one replaced it.
#[cfg(unix)]
static ORIGINAL: std::sync::OnceLock<Vec<(OsString, OsString)>> = std::sync::OnceLock::new();

#[cfg(unix)]
fn cache_path() -> std::path::PathBuf {
    crate::store::data_dir().join("login-env.bin")
}

#[cfg(unix)]
fn write_cache(path: &std::path::Path, out: &[u8]) {
    if let Err(err) = crate::store::write_atomic(path, out) {
        tracing::warn!("saving the login shell environment: {err:#}");
    }
}

#[cfg(unix)]
fn vars_of(out: &[u8]) -> anyhow::Result<Vec<(OsString, OsString)>> {
    let vars = parse_env(out);
    if vars.is_empty() {
        anyhow::bail!("the login shell printed no environment");
    }
    Ok(vars)
}

/// Runs the login shell and returns what it printed: its startup files'
/// output, [`MARKER`], then its environment. `base` replaces the inherited
/// environment.
#[cfg(unix)]
fn probe(base: Option<&[(OsString, OsString)]>) -> anyhow::Result<Vec<u8>> {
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
    cmd.args([
        "-l",
        "-i",
        "-c",
        r"printf '\0GIRARD_ENV\0'; /usr/bin/env -0",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    if let Some(base) = base {
        cmd.env_clear().envs(base.iter().cloned());
    }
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
    loop {
        if child.try_wait()?.is_some() {
            break;
        }
        if started.elapsed() > TIMEOUT {
            child.kill().ok();
            child.wait().ok();
            anyhow::bail!("{} timed out", shell.to_string_lossy());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Joined before returning, so no other thread is left once `set_var` runs.
    let out = reader
        .join()
        .map_err(|_| anyhow::anyhow!("reader panicked"))??;
    Ok(out)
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
        let out = b"Welcome!\nPATH=/wrong\n\0GIRARD_ENV\0PATH=/usr/bin:/opt/bin\0HOME=/h\0";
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
        let out = b"\0GIRARD_ENV\0OPTS=a=b\0MULTI=one\ntwo\0";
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
        let out = b"\0GIRARD_ENV\0PWD=/h\0OLDPWD=/\0SHLVL=2\0_=/usr/bin/env\0EDITOR=vi\0";
        assert_eq!(pairs(out), [("EDITOR".into(), "vi".into())]);
    }

    #[test]
    fn no_marker_means_nothing() {
        assert!(parse_env(b"PATH=/usr/bin\0").is_empty());
    }
}
