//! Secrets as files encrypted by `systemd-creds --user`, for Linux desktops
//! without a Secret Service. Each file is bound to this machine's host key
//! (and TPM2, if it has one) and to the user; it needs systemd 256 or later.

use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

/// Where the encrypted files live; see [`set_dir`].
static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Sets where the encrypted files go. Only the first call counts.
pub fn set_dir(dir: PathBuf) {
    let _ = DIR.set(dir);
}

/// Whether `systemd-creds` can encrypt and decrypt for this user. Checked
/// once, with a round trip.
pub fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        if DIR.get().is_none() {
            return false;
        }
        const NAME: &str = "girard-probe";
        match systemd_creds("encrypt", NAME, b"probe")
            .and_then(|encrypted| systemd_creds("decrypt", NAME, &encrypted))
        {
            Ok(plain) if plain == b"probe" => true,
            Ok(_) => {
                tracing::warn!("systemd-creds returned a different probe value");
                false
            }
            Err(err) => {
                tracing::info!("systemd-creds is unavailable: {err}");
                false
            }
        }
    })
}

/// The secret stored for `service` / `account`, if there's a file for it.
pub fn read(service: &str, account: &str) -> io::Result<Option<String>> {
    let Some(dir) = DIR.get() else {
        return Ok(None);
    };
    let name = name(service, account);
    let encrypted = match fs::read(dir.join(format!("{name}.cred"))) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    let plain = systemd_creds("decrypt", &name, &encrypted)?;
    String::from_utf8(plain)
        .map(Some)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

/// Encrypts `secret` into the file for `service` / `account`.
pub fn write(service: &str, account: &str, secret: &str) -> io::Result<()> {
    let dir = DIR
        .get()
        .ok_or_else(|| io::Error::other("no directory for encrypted secrets"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let name = name(service, account);
    let encrypted = systemd_creds("encrypt", &name, secret.as_bytes())?;
    let tmp = dir.join(format!("{name}.cred.tmp"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&encrypted)?;
    file.sync_all()?;
    fs::rename(&tmp, dir.join(format!("{name}.cred")))
}

/// Removes the file for `service` / `account`; a missing one is fine.
pub fn remove(service: &str, account: &str) -> io::Result<()> {
    let Some(dir) = DIR.get() else {
        return Ok(());
    };
    match fs::remove_file(dir.join(format!("{}.cred", name(service, account)))) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// The credential name, which is also the file name without `.cred`.
/// `systemd-creds` checks it on decrypt, so a file renamed to another entry
/// won't decrypt.
fn name(service: &str, account: &str) -> String {
    format!("{}@{}", escape(service), escape(account))
}

/// Keeps `[A-Za-z0-9._-]` and writes every other byte as `%XX`, so the
/// result is a safe file name and `@` can join two of them unambiguously.
fn escape(part: &str) -> String {
    let mut out = String::with_capacity(part.len());
    for byte in part.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Runs `systemd-creds --user <verb>` on `input`, returning its output.
fn systemd_creds(verb: &str, name: &str, input: &[u8]) -> io::Result<Vec<u8>> {
    let mut child = Command::new("systemd-creds")
        .args(["--user", &format!("--name={name}"), verb, "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Exit status and stderr explain a failed write better than the write
    // error itself, so check them first.
    let written = child.stdin.take().expect("stdin is piped").write_all(input);
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "systemd-creds {verb} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    written?;
    Ok(output.stdout)
}

/// A scratch directory for tests that touch real files.
#[cfg(test)]
pub(crate) fn use_test_dir() {
    set_dir(std::env::temp_dir().join(format!("girard-secrets-test-{}", std::process::id())));
}

#[cfg(test)]
mod tests {
    use super::{DIR, escape, name};

    #[test]
    fn escapes_unsafe_bytes() {
        assert_eq!(
            escape("dev.uxsoft.girard.mcp.a-1_b"),
            "dev.uxsoft.girard.mcp.a-1_b"
        );
        assert_eq!(escape("a/b c:d"), "a%2Fb%20c%3Ad");
        assert_eq!(escape("é@%"), "%C3%A9%40%25");
        assert_eq!(escape(".."), "..");
    }

    #[test]
    fn joins_service_and_account_unambiguously() {
        assert_ne!(name("a@b", "c"), name("a", "b@c"));
        assert_eq!(name("svc", "acct"), "svc@acct");
    }

    /// Touches the real `systemd-creds`: `cargo test -p secrets -- --ignored`.
    #[test]
    #[ignore]
    fn creds_round_trip() {
        super::use_test_dir();
        assert!(super::available(), "systemd-creds should work here");
        let (service, account) = ("dev.uxsoft.girard.test", "creds/round trip");
        super::write(service, account, "s3cret").unwrap();
        assert_eq!(
            super::read(service, account).unwrap().as_deref(),
            Some("s3cret")
        );

        // A file moved to another entry's name doesn't decrypt.
        let dir = DIR.get().unwrap();
        std::fs::copy(
            dir.join(format!("{}.cred", name(service, account))),
            dir.join(format!("{}.cred", name(service, "other"))),
        )
        .unwrap();
        assert!(super::read(service, "other").is_err());

        super::remove(service, "other").unwrap();
        super::remove(service, account).unwrap();
        assert_eq!(super::read(service, account).unwrap(), None);
        super::remove(service, account).unwrap();
    }
}
