//! Every secret in one keychain item, read once per process.
//!
//! macOS asks for access to each keychain item separately, and asks again
//! whenever the app's code signature changes, as it does with every ad hoc
//! signed build. One item means a new build asks once.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context as _, Result, anyhow};
use serde::{Deserialize, Serialize};

/// Where the vault is kept.
pub(crate) trait Backing {
    /// The vault's contents; `None` before anything was saved in it.
    fn read_vault(&self) -> Result<Option<String>>;
    fn write_vault(&self, contents: &str) -> Result<()>;
}

/// Secrets by service, then account.
type Entries = BTreeMap<String, BTreeMap<String, String>>;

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
        Ok(self
            .loaded(&mut state)?
            .get(service)
            .and_then(|a| a.get(account))
            .cloned())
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
        })
    }

    /// Removes the entry; a missing one is fine.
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
        })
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
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use anyhow::{Result, anyhow};

    use super::{Backing, Vault};

    #[derive(Default)]
    struct Fake {
        vault: Mutex<Option<String>>,
        vault_reads: AtomicUsize,
        fail_reads: Mutex<bool>,
        fail_writes: Mutex<bool>,
    }

    impl Fake {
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
    fn removes_entries() {
        let (fake, vault) = vault();
        vault.set("svc", "acct", "s3cret").unwrap();
        vault.set("svc", "acct", "").unwrap();
        assert_eq!(vault.get("svc", "acct").unwrap(), None);
        vault.remove("svc", "other").unwrap();
        assert_eq!(Vault::new(fake.clone()).get("svc", "acct").unwrap(), None);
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
