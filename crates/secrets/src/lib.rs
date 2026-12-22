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
use std::sync::{Arc, OnceLock};

use keyring_core as keyring;

use anyhow::{Context as _, Result};

/// Prefix of every keychain service name the app uses.
pub const SERVICE_PREFIX: &str = "dev.uxsoft.girard.";

/// The keychain item holding every secret on macOS.
#[cfg(target_os = "macos")]
const VAULT_SERVICE: &str = "dev.uxsoft.girard.vault";
#[cfg(target_os = "macos")]
const VAULT_ACCOUNT: &str = "secrets";

#[cfg(target_os = "macos")]
static VAULT: LazyLock<vault::Vault<Keychain>> = LazyLock::new(|| vault::Vault::new(Keychain));

/// The vault in the keychain.
#[cfg(target_os = "macos")]
struct Keychain;

#[cfg(target_os = "macos")]
impl vault::Backing for Keychain {
    fn read_vault(&self) -> Result<Option<String>> {
        load_exact(VAULT_SERVICE, VAULT_ACCOUNT)
    }

    fn write_vault(&self, contents: &str) -> Result<()> {
        save_exact(VAULT_SERVICE, VAULT_ACCOUNT, contents)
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

/// The OS keychain's store, once it could be opened; on Linux, the Secret
/// Service. A failure is tried again on the next call.
fn native_store() -> keyring::Result<Arc<keyring::CredentialStore>> {
    static STORE: OnceLock<Arc<keyring::CredentialStore>> = OnceLock::new();
    if let Some(store) = STORE.get() {
        return Ok(store.clone());
    }
    #[cfg(target_os = "macos")]
    let store: Arc<keyring::CredentialStore> = apple_native_keyring_store::keychain::Store::new()?;
    #[cfg(target_os = "windows")]
    let store: Arc<keyring::CredentialStore> = windows_native_keyring_store::Store::new()?;
    #[cfg(target_os = "linux")]
    let store: Arc<keyring::CredentialStore> = zbus_secret_service_keyring_store::Store::new()?;
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    return Err(keyring::Error::NotSupportedByStore(
        "no keychain on this platform".to_owned(),
    ));
    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    Ok(STORE.get_or_init(|| store).clone())
}

/// The kernel keyring, with the item names keyring 3 gave them, so secrets
/// saved there before still turn up.
#[cfg(target_os = "linux")]
fn keyutils_store() -> keyring::Result<Arc<keyring::CredentialStore>> {
    static STORE: OnceLock<Arc<keyring::CredentialStore>> = OnceLock::new();
    if let Some(store) = STORE.get() {
        return Ok(store.clone());
    }
    let store: Arc<keyring::CredentialStore> =
        linux_keyutils_keyring_store::Store::new_with_configuration(
            &std::collections::HashMap::from([("prefix", "keyring-rs:")]),
        )?;
    Ok(STORE.get_or_init(|| store).clone())
}

fn entry(backend: Backend, service: &str, account: &str) -> keyring::Result<keyring::Entry> {
    #[cfg(target_os = "linux")]
    if backend == Backend::Keyutils {
        return keyring::Entry::new_in_store(&keyutils_store()?, service, account);
    }
    let _ = backend;
    keyring::Entry::new_in_store(&native_store()?, service, account)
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

/// The secret stored for `service` / `account`, if any.
pub fn load(service: &str, account: &str) -> Result<Option<String>> {
    #[cfg(feature = "test-support")]
    if let Some(store) = memory() {
        return Ok(store.lock().unwrap().get(&key(service, account)).cloned());
    }
    #[cfg(target_os = "macos")]
    return VAULT.get(service, account);
    #[cfg(not(target_os = "macos"))]
    load_exact(service, account)
}

/// Stores `secret`; an empty one removes the entry.
pub fn save(service: &str, account: &str, secret: &str) -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(store) = memory() {
        let mut store = store.lock().unwrap();
        if secret.is_empty() {
            store.remove(&key(service, account));
        } else {
            store.insert(key(service, account), secret.to_owned());
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    return VAULT.set(service, account, secret);
    #[cfg(not(target_os = "macos"))]
    item_save(service, account, secret)
}

/// Removes the entry; a missing one is fine.
pub fn clear(service: &str, account: &str) -> Result<()> {
    #[cfg(feature = "test-support")]
    if let Some(store) = memory() {
        store.lock().unwrap().remove(&key(service, account));
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    return VAULT.remove(service, account);
    #[cfg(not(target_os = "macos"))]
    clear_exact(service, account)
}

/// Secrets kept in memory instead of the keychain, once
/// [`use_memory_store`] was called.
#[cfg(feature = "test-support")]
static MEMORY: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), String>>,
> = std::sync::OnceLock::new();

/// Keeps every secret in memory for the rest of the process, so tests never
/// touch the real keychain.
#[cfg(feature = "test-support")]
pub fn use_memory_store() {
    MEMORY.get_or_init(Default::default);
}

#[cfg(feature = "test-support")]
fn memory() -> Option<&'static std::sync::Mutex<std::collections::HashMap<(String, String), String>>>
{
    MEMORY.get()
}

#[cfg(feature = "test-support")]
fn key(service: &str, account: &str) -> (String, String) {
    (service.to_owned(), account.to_owned())
}

fn load_exact(service: &str, account: &str) -> Result<Option<String>> {
    match with_backend(|b| get(b, service, account)) {
        Ok(secret) => Ok(Some(secret)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Couldn't read {service} from the keychain")),
    }
}

/// Stores `secret` in its own item; an empty one removes the item.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn item_save(service: &str, account: &str, secret: &str) -> Result<()> {
    if secret.is_empty() {
        return clear_exact(service, account);
    }
    save_exact(service, account, secret)
}

fn save_exact(service: &str, account: &str, secret: &str) -> Result<()> {
    with_backend(|b| set(b, service, account, secret))
        .with_context(|| format!("Couldn't save {service} to the keychain"))
}

fn clear_exact(service: &str, account: &str) -> Result<()> {
    match with_backend(|b| delete(b, service, account)) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e).with_context(|| format!("Couldn't remove {service} from the keychain")),
    }
}

#[cfg(test)]
mod tests {
    use super::SERVICE_PREFIX;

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
}
