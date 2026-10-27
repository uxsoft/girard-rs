//! Every secret in one keychain item, read once per process.
//!
//! macOS asks for access to each keychain item separately, and asks again
//! whenever the app's code signature changes, as it does with every ad hoc
//! signed build. One item means a new build asks once. Secrets saved in
//! their own items before the vault are moved into it when first read.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context as _, Result, anyhow};
use serde::{Deserialize, Serialize};

/// Where the vault and the secrets from before it are kept.
pub(crate) trait Backing {
    /// The vault's contents; `None` before anything was saved in it.
    fn read_vault(&self) -> Result<Option<String>>;
    fn write_vault(&self, contents: &str) -> Result<()>;
    /// A secret kept in its own item, from before the vault.
    fn load_item(&self, service: &str, account: &str) -> Result<Option<String>>;
    /// Removes a secret's own item; a missing one is fine.
    fn clear_item(&self, service: &str, account: &str) -> Result<()>;
}

/// Secrets by service, then account.
type Entries = BTreeMap<String, BTreeMap<String, String>>;

type Key = (String, String);

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    entries: Entries,
}

#[derive(Default)]
struct State {
    /// `None` until the vault is first read; an error if that failed, which
    /// is kept so lookups don't ask again after a denied prompt. Saving, a
    /// deliberate act, reads it again.
    entries: Option<Result<Entries, String>>,
    /// Secrets whose own item was already looked at, or removed.
    checked: HashSet<Key>,
    /// Secrets whose own item couldn't be read, so it isn't asked for again.
    unreadable: HashMap<Key, String>,
}

pub(crate) struct Vault<B> {
    backing: B,
    /// Held across keychain calls, so concurrent first reads wait for one
    /// prompt instead of each showing their own.
    state: Mutex<State>,
}

impl<B: Backing> Vault<B> {
    pub(crate) fn new(backing: B) -> Self {
        Self {
            backing,
            state: Mutex::default(),
        }
    }

    /// The secret stored for `service` / `account`, if any.
    pub(crate) fn get(&self, service: &str, account: &str) -> Result<Option<String>> {
        let mut state = self.lock();
        if let Some(secret) = self
            .loaded(&mut state)?
            .get(service)
            .and_then(|a| a.get(account))
        {
            return Ok(Some(secret.clone()));
        }
        let key = (service.to_owned(), account.to_owned());
        if let Some(err) = state.unreadable.get(&key) {
            return Err(anyhow!("{err}"));
        }
        if !state.checked.insert(key.clone()) {
            return Ok(None);
        }
        let secret = match self.backing.load_item(service, account) {
            Ok(Some(secret)) => secret,
            Ok(None) => return Ok(None),
            Err(err) => {
                let err = format!("{err:#}");
                state.unreadable.insert(key, err.clone());
                return Err(anyhow!(err));
            }
        };
        match self.update(&mut state, |entries| {
            insert(entries, service, account, &secret)
        }) {
            Ok(()) => {
                if let Err(err) = self.backing.clear_item(service, account) {
                    tracing::warn!("{err:#}");
                }
            }
            Err(err) => {
                tracing::warn!("{err:#}");
                // Kept for this run; the next one moves it again.
                if let Some(Ok(entries)) = &mut state.entries {
                    insert(entries, service, account, &secret);
                }
            }
        }
        Ok(Some(secret))
    }

    /// Stores `secret`; an empty one removes the entry.
    pub(crate) fn set(&self, service: &str, account: &str, secret: &str) -> Result<()> {
        if secret.is_empty() {
            return self.remove(service, account);
        }
        let mut state = self.lock();
        self.reloaded(&mut state)?;
        self.update(&mut state, |entries| {
            insert(entries, service, account, secret)
        })?;
        // The vault entry takes precedence; the old item only lingers.
        if let Err(err) = self.forget_item(&mut state, service, account) {
            tracing::warn!("{err:#}");
        }
        Ok(())
    }

    /// Removes the entry, and the secret's own item so it can't come back;
    /// a missing one is fine.
    pub(crate) fn remove(&self, service: &str, account: &str) -> Result<()> {
        let mut state = self.lock();
        self.reloaded(&mut state)?;
        self.update(&mut state, |entries| {
            let Some(accounts) = entries.get_mut(service) else {
                return false;
            };
            let removed = accounts.remove(account).is_some();
            if accounts.is_empty() {
                entries.remove(service);
            }
            removed
        })?;
        self.forget_item(&mut state, service, account)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// The entries, reading the vault the first time.
    fn loaded<'a>(&self, state: &'a mut State) -> Result<&'a mut Entries> {
        let entries = match state.entries.take() {
            Some(entries) => entries,
            None => self
                .read()
                .map(|file| file.entries)
                .map_err(|err| format!("{err:#}")),
        };
        state
            .entries
            .insert(entries)
            .as_mut()
            .map_err(|err| anyhow!("{err}"))
    }

    /// The entries, reading the vault again if that failed before.
    fn reloaded<'a>(&self, state: &'a mut State) -> Result<&'a mut Entries> {
        if matches!(state.entries, Some(Err(_))) {
            state.entries = None;
        }
        self.loaded(state)
    }

    /// The vault as it is now.
    fn read(&self) -> Result<File> {
        match self.backing.read_vault()? {
            Some(contents) => parse(&contents),
            None => Ok(File {
                version: VERSION,
                entries: Entries::new(),
            }),
        }
    }

    /// Applies `change` to the vault as it is now, which another process
    /// may have changed, and saves it if `change` returns true. The entries
    /// in memory only change once it's saved.
    fn update(&self, state: &mut State, change: impl FnOnce(&mut Entries) -> bool) -> Result<()> {
        let mut file = self.read()?;
        if change(&mut file.entries) {
            file.version = VERSION;
            self.backing.write_vault(&serde_json::to_string(&file)?)?;
        }
        state.entries = Some(Ok(file.entries));
        Ok(())
    }

    /// Removes the secret's own item, unless that was already done or it
    /// turned out to be missing.
    fn forget_item(&self, state: &mut State, service: &str, account: &str) -> Result<()> {
        let key = (service.to_owned(), account.to_owned());
        if state.checked.contains(&key) && !state.unreadable.contains_key(&key) {
            return Ok(());
        }
        self.backing.clear_item(service, account)?;
        state.unreadable.remove(&key);
        state.checked.insert(key);
        Ok(())
    }
}

fn parse(contents: &str) -> Result<File> {
    serde_json::from_str(contents).context("Unreadable keychain vault")
}

/// Inserts `secret`, returning whether that changed anything.
fn insert(entries: &mut Entries, service: &str, account: &str, secret: &str) -> bool {
    let accounts = entries.entry(service.to_owned()).or_default();
    accounts
        .insert(account.to_owned(), secret.to_owned())
        .as_deref()
        != Some(secret)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::{Result, anyhow};

    use super::{Backing, Vault};

    #[derive(Default)]
    struct Fake {
        vault: Mutex<Option<String>>,
        items: Mutex<HashMap<(String, String), String>>,
        vault_reads: AtomicUsize,
        item_reads: AtomicUsize,
        fail_reads: Mutex<bool>,
        fail_writes: Mutex<bool>,
        fail_items: Mutex<bool>,
    }

    impl Fake {
        fn item(&self, service: &str, account: &str) -> Option<String> {
            let key = (service.to_owned(), account.to_owned());
            self.items.lock().unwrap().get(&key).cloned()
        }

        fn add_item(&self, service: &str, account: &str, secret: &str) {
            let key = (service.to_owned(), account.to_owned());
            self.items.lock().unwrap().insert(key, secret.to_owned());
        }

        fn vault(&self) -> Option<String> {
            self.vault.lock().unwrap().clone()
        }
    }

    impl Backing for Arc<Fake> {
        fn read_vault(&self) -> Result<Option<String>> {
            self.vault_reads.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(5));
            if *self.fail_reads.lock().unwrap() {
                return Err(anyhow!("denied"));
            }
            Ok(self.vault())
        }

        fn write_vault(&self, contents: &str) -> Result<()> {
            if *self.fail_writes.lock().unwrap() {
                return Err(anyhow!("can't write"));
            }
            *self.vault.lock().unwrap() = Some(contents.to_owned());
            Ok(())
        }

        fn load_item(&self, service: &str, account: &str) -> Result<Option<String>> {
            self.item_reads.fetch_add(1, Ordering::SeqCst);
            if *self.fail_items.lock().unwrap() {
                return Err(anyhow!("item denied"));
            }
            Ok(self.item(service, account))
        }

        fn clear_item(&self, service: &str, account: &str) -> Result<()> {
            let key = (service.to_owned(), account.to_owned());
            self.items.lock().unwrap().remove(&key);
            Ok(())
        }
    }

    fn vault() -> (Arc<Fake>, Vault<Arc<Fake>>) {
        let fake = Arc::new(Fake::default());
        (fake.clone(), Vault::new(fake))
    }

    #[test]
    fn reads_the_vault_once() {
        let (fake, vault) = vault();
        vault.set("svc", "acct", "s3cret").unwrap();
        let other = Vault::new(fake.clone());
        let reads = fake.vault_reads.load(Ordering::SeqCst);
        for _ in 0..5 {
            assert_eq!(other.get("svc", "acct").unwrap().as_deref(), Some("s3cret"));
            assert_eq!(other.get("svc", "missing").unwrap(), None);
        }
        assert_eq!(fake.vault_reads.load(Ordering::SeqCst), reads + 1);
    }

    #[test]
    fn concurrent_first_reads_share_one_read() {
        let (fake, vault) = vault();
        let vault = Arc::new(vault);
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let vault = vault.clone();
                std::thread::spawn(move || vault.get("svc", &format!("acct{i}")).unwrap())
            })
            .collect();
        for thread in threads {
            assert_eq!(thread.join().unwrap(), None);
        }
        assert_eq!(fake.vault_reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn moves_old_items_into_the_vault() {
        let (fake, vault) = vault();
        fake.add_item("svc", "acct", "old");
        assert_eq!(vault.get("svc", "acct").unwrap().as_deref(), Some("old"));
        assert_eq!(fake.item("svc", "acct"), None);
        assert!(fake.vault().unwrap().contains("old"));
        let item_reads = fake.item_reads.load(Ordering::SeqCst);
        assert_eq!(vault.get("svc", "acct").unwrap().as_deref(), Some("old"));
        assert_eq!(fake.item_reads.load(Ordering::SeqCst), item_reads);
        // A new process finds it in the vault.
        let next = Vault::new(fake.clone());
        assert_eq!(next.get("svc", "acct").unwrap().as_deref(), Some("old"));
        assert_eq!(fake.item_reads.load(Ordering::SeqCst), item_reads);
    }

    #[test]
    fn looks_for_a_missing_item_once() {
        let (fake, vault) = vault();
        for _ in 0..3 {
            assert_eq!(vault.get("svc", "acct").unwrap(), None);
        }
        assert_eq!(fake.item_reads.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn keeps_an_unreadable_item_unread() {
        let (fake, vault) = vault();
        fake.add_item("svc", "acct", "old");
        *fake.fail_items.lock().unwrap() = true;
        assert!(vault.get("svc", "acct").is_err());
        assert!(vault.get("svc", "acct").is_err());
        assert_eq!(fake.item_reads.load(Ordering::SeqCst), 1);
        // Saving a new value replaces it.
        vault.set("svc", "acct", "new").unwrap();
        assert_eq!(fake.item("svc", "acct"), None);
        assert_eq!(vault.get("svc", "acct").unwrap().as_deref(), Some("new"));
    }

    #[test]
    fn keeps_a_failed_read_until_a_save() {
        let (fake, vault) = vault();
        *fake.fail_reads.lock().unwrap() = true;
        assert!(vault.get("svc", "acct").is_err());
        assert!(vault.get("svc", "other").is_err());
        assert_eq!(fake.vault_reads.load(Ordering::SeqCst), 1);
        assert!(vault.set("svc", "acct", "s3cret").is_err());
        assert_eq!(fake.vault_reads.load(Ordering::SeqCst), 2);
        *fake.fail_reads.lock().unwrap() = false;
        vault.set("svc", "acct", "s3cret").unwrap();
        assert_eq!(vault.get("svc", "acct").unwrap().as_deref(), Some("s3cret"));
    }

    #[test]
    fn a_failed_write_changes_nothing() {
        let (fake, vault) = vault();
        vault.set("svc", "acct", "one").unwrap();
        *fake.fail_writes.lock().unwrap() = true;
        assert!(vault.set("svc", "acct", "two").is_err());
        assert!(vault.remove("svc", "acct").is_err());
        assert_eq!(vault.get("svc", "acct").unwrap().as_deref(), Some("one"));
    }

    #[test]
    fn keeps_what_another_process_saved() {
        let (fake, vault) = vault();
        assert_eq!(vault.get("svc", "acct").unwrap(), None);
        Vault::new(fake.clone())
            .set("github", "oauth-token", "tok")
            .unwrap();
        vault.set("svc", "acct", "s3cret").unwrap();
        assert_eq!(
            vault.get("github", "oauth-token").unwrap().as_deref(),
            Some("tok")
        );
        let next = Vault::new(fake.clone());
        assert_eq!(next.get("svc", "acct").unwrap().as_deref(), Some("s3cret"));
        assert_eq!(
            next.get("github", "oauth-token").unwrap().as_deref(),
            Some("tok")
        );
    }

    #[test]
    fn removes_entries_and_old_items() {
        let (fake, vault) = vault();
        vault.set("svc", "acct", "s3cret").unwrap();
        vault.set("svc", "acct", "").unwrap();
        assert_eq!(vault.get("svc", "acct").unwrap(), None);
        fake.add_item("svc", "other", "old");
        vault.remove("svc", "other").unwrap();
        assert_eq!(fake.item("svc", "other"), None);
        assert_eq!(Vault::new(fake.clone()).get("svc", "other").unwrap(), None);
        assert_eq!(
            fake.vault().as_deref(),
            Some(r#"{"version":1,"entries":{}}"#)
        );
    }

    #[test]
    fn leaves_an_unreadable_vault_alone() {
        let (fake, vault) = vault();
        *fake.vault.lock().unwrap() = Some("not json".into());
        assert!(vault.get("svc", "acct").is_err());
        assert!(vault.set("svc", "acct", "s3cret").is_err());
        assert_eq!(fake.vault().as_deref(), Some("not json"));
    }
}
