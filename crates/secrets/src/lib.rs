//! Secrets in the OS keychain, so nothing sensitive is written to disk in
//! plain text: macOS Keychain, Windows Credential Manager, and on Linux the
//! Secret Service (GNOME Keyring / KWallet).
//!
//! Linux desktops without a Secret Service fall back to the kernel keyring,
//! which keeps secrets in memory only and loses them on reboot;
//! [`is_persistent`] tells the UI so it can warn.
//!
//! Calls can block on an unlock prompt; keep them off the UI thread.

use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};

/// Set once the Secret Service turned out to be unavailable.
static FALLBACK: AtomicBool = AtomicBool::new(false);

/// Whether secrets survive a reboot. Only false on Linux without a Secret
/// Service, once a keychain call has found that out (see [`probe`]).
pub fn is_persistent() -> bool {
    !FALLBACK.load(Ordering::Relaxed)
}

/// Touches the keychain so [`is_persistent`] is accurate.
pub fn probe() {
    if let Err(err) = load("dev.zedpilot.probe", "probe") {
        tracing::warn!("{err:#}");
    }
}

fn entry(service: &str, account: &str) -> keyring::Result<keyring::Entry> {
    #[cfg(target_os = "linux")]
    if FALLBACK.load(Ordering::Relaxed) {
        let credential =
            keyring::keyutils::KeyutilsCredential::new_with_target(None, service, account)?;
        return Ok(keyring::Entry::new_with_credential(Box::new(credential)));
    }
    keyring::Entry::new(service, account)
}

/// Runs `op` on the entry, switching to the kernel keyring if the Secret
/// Service isn't there.
fn with_entry<T>(
    service: &str,
    account: &str,
    op: impl Fn(&keyring::Entry) -> keyring::Result<T>,
) -> keyring::Result<T> {
    #[cfg(target_os = "linux")]
    let used_fallback = FALLBACK.load(Ordering::Relaxed);
    let result = op(&entry(service, account)?);
    // A concurrent call may have switched over while this one tried the
    // Secret Service; retry with the fallback either way.
    #[cfg(target_os = "linux")]
    if let Err(keyring::Error::PlatformFailure(err) | keyring::Error::NoStorageAccess(err)) =
        &result
        && !used_fallback
    {
        if !FALLBACK.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "No Secret Service ({err}); keeping secrets in the kernel keyring until reboot"
            );
        }
        return op(&entry(service, account)?);
    }
    result
}

/// The secret stored for `service` / `account`, if any.
pub fn load(service: &str, account: &str) -> Result<Option<String>> {
    match with_entry(service, account, |e| e.get_password()) {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Couldn't read {service} from the keychain")),
    }
}

/// Stores `secret`; an empty one removes the entry.
pub fn save(service: &str, account: &str, secret: &str) -> Result<()> {
    if secret.is_empty() {
        return clear(service, account);
    }
    with_entry(service, account, |e| e.set_password(secret))
        .with_context(|| format!("Couldn't save {service} to the keychain"))
}

/// Removes the entry; a missing one is fine.
pub fn clear(service: &str, account: &str) -> Result<()> {
    match with_entry(service, account, |e| e.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Couldn't remove {service} from the keychain")),
    }
}

#[cfg(test)]
mod tests {
    /// Touches the real keychain: `cargo test -p secrets -- --ignored`.
    #[test]
    #[ignore]
    fn round_trips_through_the_keychain() {
        let (service, account) = ("dev.zedpilot.test", "round-trip");
        if let Err(err) = super::save(service, account, "s3cret") {
            panic!("{err:#}");
        }
        assert_eq!(
            super::load(service, account).unwrap().as_deref(),
            Some("s3cret")
        );
        super::clear(service, account).unwrap();
        assert_eq!(super::load(service, account).unwrap(), None);
        println!("persistent: {}", super::is_persistent());
    }
}
