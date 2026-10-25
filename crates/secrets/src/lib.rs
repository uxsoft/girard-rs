//! Secrets in the OS keychain, so nothing sensitive is written to disk in
//! plain text: macOS Keychain, Windows Credential Manager, and on Linux the
//! Secret Service (GNOME Keyring / KWallet).
//!
//! On macOS every secret is kept in one item, the vault (see [`vault`]), so
//! a new build of the app asks for keychain access once rather than once
//! per secret.
//!
//! Linux desktops without a Secret Service fall back to files encrypted by
//! `systemd-creds` (systemd 256 or later), and failing that to the kernel
//! keyring, which keeps secrets in memory only and loses them on reboot;
//! [`is_persistent`] tells the UI so it can warn.
//!
//! Calls can block on an unlock prompt; keep them off the UI thread.

#[cfg(target_os = "linux")]
mod creds;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod vault;

use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use anyhow::{Context as _, Result};

/// Prefix of every keychain service name the app uses.
pub const SERVICE_PREFIX: &str = "dev.uxsoft.girard.";

/// The prefixes the app used under its earlier names, Wisp and before it
/// zedpilot, newest first; [`load`] moves entries found under them to
/// [`SERVICE_PREFIX`].
const LEGACY_PREFIXES: [&str; 2] = ["dev.uxsoft.wisp.", "dev.zedpilot."];

/// The keychain item holding every secret on macOS.
#[cfg(target_os = "macos")]
const VAULT_SERVICE: &str = "dev.uxsoft.girard.vault";
/// The vault as Wisp named it, read when there is no vault yet.
#[cfg(target_os = "macos")]
const LEGACY_VAULT_SERVICE: &str = "dev.uxsoft.wisp.vault";
#[cfg(target_os = "macos")]
const VAULT_ACCOUNT: &str = "secrets";

#[cfg(target_os = "macos")]
static VAULT: LazyLock<vault::Vault<Keychain>> = LazyLock::new(|| vault::Vault::new(Keychain));

/// The vault in the keychain, with each secret's own item from before it.
#[cfg(target_os = "macos")]
struct Keychain;

#[cfg(target_os = "macos")]
impl vault::Backing for Keychain {
    fn read_vault(&self) -> Result<Option<String>> {
        if let Some(contents) = load_exact(VAULT_SERVICE, VAULT_ACCOUNT)? {
            return Ok(Some(contents));
        }
        let Some(contents) = load_exact(LEGACY_VAULT_SERVICE, VAULT_ACCOUNT)? else {
            return Ok(None);
        };
        save_exact(VAULT_SERVICE, VAULT_ACCOUNT, &contents)?;
        if let Err(err) = clear_exact(LEGACY_VAULT_SERVICE, VAULT_ACCOUNT) {
            tracing::warn!("{err:#}");
        }
        Ok(Some(contents))
    }

    fn write_vault(&self, contents: &str) -> Result<()> {
        save_exact(VAULT_SERVICE, VAULT_ACCOUNT, contents)
    }

    fn load_item(&self, service: &str, account: &str) -> Result<Option<String>> {
        item_load(service, account)
    }

    fn clear_item(&self, service: &str, account: &str) -> Result<()> {
        item_clear(service, account)
    }
}

/// Where secrets are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum Backend {
    /// The OS keychain; on Linux, the Secret Service.
    Native = 0,
    /// Linux without a Secret Service: `systemd-creds` encrypted files.
    Creds = 1,
    /// Linux without either: the kernel keyring, until reboot.
    Keyutils = 2,
}

/// The [`Backend`] in use; it only moves away from `Native` once the Secret
/// Service turned out to be unavailable.
static BACKEND: AtomicU8 = AtomicU8::new(Backend::Native as u8);

fn backend() -> Backend {
    match BACKEND.load(Ordering::Relaxed) {
        1 => Backend::Creds,
        2 => Backend::Keyutils,
        _ => Backend::Native,
    }
}

/// Whether secrets survive a reboot. Only false on Linux without a Secret
/// Service or `systemd-creds`, once a keychain call has found that out (see
/// [`probe`]).
pub fn is_persistent() -> bool {
    backend() != Backend::Keyutils
}

/// Touches the keychain so [`is_persistent`] is accurate.
pub fn probe() {
    if let Err(err) = load(&format!("{SERVICE_PREFIX}probe"), "probe") {
        tracing::warn!("{err:#}");
    }
}

/// Where secrets go as `systemd-creds` encrypted files when Linux has no
/// Secret Service. Call it before anything else here; without it that
/// fallback is skipped.
pub fn set_file_dir(dir: PathBuf) {
    #[cfg(target_os = "linux")]
    creds::set_dir(dir);
    #[cfg(not(target_os = "linux"))]
    let _ = dir;
}

fn entry(backend: Backend, service: &str, account: &str) -> keyring::Result<keyring::Entry> {
    #[cfg(target_os = "linux")]
    if backend == Backend::Keyutils {
        let credential =
            keyring::keyutils::KeyutilsCredential::new_with_target(None, service, account)?;
        return Ok(keyring::Entry::new_with_credential(Box::new(credential)));
    }
    let _ = backend;
    keyring::Entry::new(service, account)
}

#[cfg(target_os = "linux")]
fn creds_error(err: std::io::Error) -> keyring::Error {
    keyring::Error::PlatformFailure(Box::new(err))
}

fn get(backend: Backend, service: &str, account: &str) -> keyring::Result<String> {
    #[cfg(target_os = "linux")]
    if backend == Backend::Creds {
        return creds::read(service, account)
            .map_err(creds_error)?
            .ok_or(keyring::Error::NoEntry);
    }
    entry(backend, service, account)?.get_password()
}

fn set(backend: Backend, service: &str, account: &str, secret: &str) -> keyring::Result<()> {
    #[cfg(target_os = "linux")]
    if backend == Backend::Creds {
        return creds::write(service, account, secret).map_err(creds_error);
    }
    entry(backend, service, account)?.set_password(secret)
}

/// Deletes the entry; a missing one is [`keyring::Error::NoEntry`].
fn delete(backend: Backend, service: &str, account: &str) -> keyring::Result<()> {
    #[cfg(target_os = "linux")]
    if backend == Backend::Creds {
        // Removing a missing file succeeds, which callers treat the same.
        return creds::remove(service, account).map_err(creds_error);
    }
    entry(backend, service, account)?.delete_credential()
}

/// Runs `op` on the current backend, moving on to the next one if the
/// Secret Service isn't there.
fn with_backend<T>(op: impl Fn(Backend) -> keyring::Result<T>) -> keyring::Result<T> {
    let used = backend();
    let result = op(used);
    // A concurrent call may have switched over while this one tried the
    // Secret Service; retry with the fallback either way.
    #[cfg(target_os = "linux")]
    if used == Backend::Native
        && let Err(keyring::Error::PlatformFailure(err) | keyring::Error::NoStorageAccess(err)) =
            &result
    {
        let fallback = if creds::available() {
            Backend::Creds
        } else {
            Backend::Keyutils
        };
        if BACKEND
            .compare_exchange(
                Backend::Native as u8,
                fallback as u8,
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_ok()
        {
            match fallback {
                Backend::Creds => tracing::warn!(
                    "No Secret Service ({err}); keeping secrets in files encrypted by systemd-creds"
                ),
                _ => tracing::warn!(
                    "No Secret Service ({err}) or systemd-creds; keeping secrets in the kernel \
                     keyring until reboot"
                ),
            }
        }
        return op(backend());
    }
    result
}

/// Where a secret saved under another backend may be waiting: in the kernel
/// keyring from before `systemd-creds` was used, or in a `systemd-creds` file
/// from before a Secret Service was installed.
#[cfg(target_os = "linux")]
fn stranded_in(backend: Backend) -> Option<Backend> {
    match backend {
        Backend::Native => Some(Backend::Creds),
        Backend::Creds => Some(Backend::Keyutils),
        Backend::Keyutils => None,
    }
}

/// Moves a secret found in [`stranded_in`] to the current backend.
#[cfg(target_os = "linux")]
fn rescue_stranded(service: &str, account: &str) -> Option<String> {
    let source = stranded_in(backend())?;
    let secret = match get(source, service, account) {
        Ok(secret) => secret,
        Err(keyring::Error::NoEntry) => return None,
        Err(err) => {
            tracing::warn!("Couldn't read {service} from {source:?}: {err}");
            return None;
        }
    };
    match save_exact(service, account, &secret) {
        Ok(()) => {
            if let Err(err) = delete(source, service, account) {
                tracing::warn!("Couldn't remove {service} from {source:?}: {err}");
            }
        }
        Err(err) => tracing::warn!("{err:#}"),
    }
    Some(secret)
}

/// The pre-rename service names for `service`, newest first.
fn legacy_services(service: &str) -> Vec<String> {
    let Some(rest) = service.strip_prefix(SERVICE_PREFIX) else {
        return Vec::new();
    };
    LEGACY_PREFIXES
        .iter()
        .map(|prefix| format!("{prefix}{rest}"))
        .collect()
}

/// The secret stored for `service` / `account`, if any. A secret only found
/// in its own item (macOS), under the legacy name, or in a fallback store
/// used earlier, is moved to where it belongs now.
pub fn load(service: &str, account: &str) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    return VAULT.get(service, account);
    #[cfg(not(target_os = "macos"))]
    item_load(service, account)
}

/// Stores `secret`; an empty one removes the entry.
pub fn save(service: &str, account: &str, secret: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    return VAULT.set(service, account, secret);
    #[cfg(not(target_os = "macos"))]
    item_save(service, account, secret)
}

/// Removes the entry, and any legacy or stranded one so [`load`] can't bring
/// it back; a missing one is fine.
pub fn clear(service: &str, account: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    return VAULT.remove(service, account);
    #[cfg(not(target_os = "macos"))]
    item_clear(service, account)
}

/// The secret kept in its own item for `service` / `account`, moved there
/// from the legacy name or a fallback store used earlier if only found
/// there.
fn item_load(service: &str, account: &str) -> Result<Option<String>> {
    if let Some(secret) = load_exact(service, account)? {
        return Ok(Some(secret));
    }
    #[cfg(target_os = "linux")]
    if let Some(secret) = rescue_stranded(service, account) {
        return Ok(Some(secret));
    }
    for legacy in legacy_services(service) {
        let secret = match load_exact(&legacy, account) {
            Ok(Some(secret)) => secret,
            Ok(None) => continue,
            Err(err) => {
                tracing::warn!("{err:#}");
                continue;
            }
        };
        match item_save(service, account, &secret) {
            Ok(()) => {
                if let Err(err) = clear_exact(&legacy, account) {
                    tracing::warn!("{err:#}");
                }
            }
            Err(err) => tracing::warn!("{err:#}"),
        }
        return Ok(Some(secret));
    }
    Ok(None)
}

fn load_exact(service: &str, account: &str) -> Result<Option<String>> {
    match with_backend(|b| get(b, service, account)) {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Couldn't read {service} from the keychain")),
    }
}

/// Stores `secret` in its own item; an empty one removes the item.
fn item_save(service: &str, account: &str, secret: &str) -> Result<()> {
    if secret.is_empty() {
        return item_clear(service, account);
    }
    save_exact(service, account, secret)
}

fn save_exact(service: &str, account: &str, secret: &str) -> Result<()> {
    with_backend(|b| set(b, service, account, secret))
        .with_context(|| format!("Couldn't save {service} to the keychain"))
}

/// Removes the secret's own item, and any legacy or stranded one so
/// [`item_load`] can't bring it back; a missing one is fine.
fn item_clear(service: &str, account: &str) -> Result<()> {
    for legacy in legacy_services(service) {
        if let Err(err) = clear_exact(&legacy, account) {
            tracing::warn!("{err:#}");
        }
    }
    clear_exact(service, account)?;
    #[cfg(target_os = "linux")]
    if let Some(source) = stranded_in(backend()) {
        match delete(source, service, account) {
            Ok(()) | Err(keyring::Error::NoEntry) => {}
            Err(err) => tracing::warn!("Couldn't remove {service} from {source:?}: {err}"),
        }
    }
    Ok(())
}

fn clear_exact(service: &str, account: &str) -> Result<()> {
    match with_backend(|b| delete(b, service, account)) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Couldn't remove {service} from the keychain")),
    }
}

#[cfg(test)]
mod tests {
    use super::{SERVICE_PREFIX, legacy_services};

    #[test]
    fn maps_services_to_their_legacy_names() {
        assert_eq!(
            legacy_services(&format!("{SERVICE_PREFIX}provider.openai")),
            [
                "dev.uxsoft.wisp.provider.openai",
                "dev.zedpilot.provider.openai"
            ]
        );
        assert!(legacy_services("other.service").is_empty());
    }

    /// Touches the real keychain: `cargo test -p secrets -- --ignored`.
    #[test]
    #[ignore]
    fn round_trips_through_the_keychain() {
        #[cfg(target_os = "linux")]
        crate::creds::use_test_dir();
        let (service, account) = (&format!("{SERVICE_PREFIX}test"), "round-trip");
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

    /// Touches the real keychain: `cargo test -p secrets -- --ignored`.
    #[test]
    #[ignore]
    fn moves_legacy_secrets_on_load() {
        #[cfg(target_os = "linux")]
        crate::creds::use_test_dir();
        let (service, account) = (&format!("{SERVICE_PREFIX}test"), "migration");
        let legacy = legacy_services(service).remove(0);
        super::item_save(&legacy, account, "old").unwrap();
        assert_eq!(
            super::load(service, account).unwrap().as_deref(),
            Some("old")
        );
        assert_eq!(super::load_exact(&legacy, account).unwrap(), None);
        // On macOS it went on into the vault.
        let expected = if cfg!(target_os = "macos") {
            None
        } else {
            Some("old")
        };
        assert_eq!(
            super::load_exact(service, account).unwrap().as_deref(),
            expected
        );
        super::clear(service, account).unwrap();
    }

    /// Touches the real keychain: `cargo test -p secrets -- --ignored`.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn moves_items_into_the_vault() {
        let (service, account) = (&format!("{SERVICE_PREFIX}test"), "vault");
        super::item_save(service, account, "old").unwrap();
        assert_eq!(
            super::load(service, account).unwrap().as_deref(),
            Some("old")
        );
        assert_eq!(super::load_exact(service, account).unwrap(), None);
        super::clear(service, account).unwrap();
        assert_eq!(super::load(service, account).unwrap(), None);
    }
}
