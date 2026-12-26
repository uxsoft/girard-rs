//! Creating a project: its folder and first commit, and its GitHub
//! repository unless it's to live only on this computer. The New Project
//! dialog and paired devices (`workspace/remote_projects.rs`) share it.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use futures::channel::mpsc;
use serde::{Deserialize, Serialize};

use crate::{
    github::{self, Account},
    store,
};

/// What the last project was created with, in `new_project.json`.
#[derive(Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default = "yes")]
    pub github: bool,
    #[serde(default)]
    pub public: bool,
    /// [`Owner::key`] of the owner last created under.
    #[serde(default)]
    pub owner: Option<String>,
}

fn yes() -> bool {
    true
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            github: true,
            public: false,
            owner: None,
        }
    }
}

impl Prefs {
    const FILE: &str = "new_project.json";

    pub fn load() -> Self {
        store::load_setting(Self::FILE)
    }

    pub fn save(&self) {
        store::save_quietly(Self::FILE, self, "new project preferences");
    }
}

/// Who a new repository belongs to: a signed-in account, or one of its
/// organizations created as that account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    pub account: Account,
    pub org: Option<String>,
}

impl Owner {
    pub fn label(&self) -> String {
        match &self.org {
            Some(org) => format!("{org} (as {})", self.account.label()),
            None => self.account.label(),
        }
    }

    pub fn login(&self) -> &str {
        self.org.as_deref().unwrap_or(&self.account.login)
    }

    pub fn key(&self) -> String {
        match &self.org {
            Some(org) => format!("{}/{org}", self.account.label()),
            None => self.account.label(),
        }
    }
}

/// Why `name` can't name a project.
pub const BAD_NAME: &str =
    "Name the project with letters, digits, “.”, “-” or “_”, without spaces.";

/// The GitHub repository a new project gets.
pub struct NewRepo {
    pub owner: Owner,
    pub private: bool,
}

/// Creates the project `name` in `dest`, sending the step it's at to
/// `progress`. `published` is set once the GitHub repository exists: the
/// folder is then kept whatever happens. Answers what went wrong after that,
/// if anything. Must run on the tokio runtime.
pub async fn create(
    name: String,
    dest: PathBuf,
    repo: Option<NewRepo>,
    published: Arc<AtomicBool>,
    progress: mpsc::UnboundedSender<String>,
) -> Result<Option<String>> {
    let (dir, readme) = (dest.clone(), github::readme(&name));
    tokio::task::spawn_blocking(move || {
        github::init_repo(&dir)?;
        github::initial_commit(&dir, &readme)
    })
    .await??;
    let Some(NewRepo { owner, private }) = repo else {
        return Ok(None);
    };
    let _ = progress.unbounded_send(format!("Creating {}/{name} on GitHub…", owner.login()));
    let auth = github::account_auth(&owner.account).await?;
    let repo = github::create_repo(&auth, owner.org.as_deref(), &name, private).await?;
    published.store(true, Ordering::SeqCst);
    let _ = progress.unbounded_send("Pushing…".into());
    let full_name = repo.name_with_owner.clone();
    let pushed = tokio::task::spawn_blocking(move || github::publish(&dest, &repo, &owner.account))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|r| r);
    Ok(pushed.err().map(|err| {
        format!("Created {full_name} on GitHub, but pushing the first commit failed: {err:#}")
    }))
}

/// How long a stopped git gets to let go of the folder it wrote to.
pub const LET_GO: Duration = Duration::from_millis(300);

/// Removes what a failed or cancelled creation left in `dir`, after `delay`.
pub fn remove_later(dir: PathBuf, delay: Duration) {
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        let _ = std::fs::remove_dir_all(dir);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_default_to_private_github_repositories() {
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(prefs.github && !prefs.public && prefs.owner.is_none());
        let owner = Owner {
            account: Account {
                host: "ghe.corp.com".into(),
                login: "me".into(),
                active: false,
            },
            org: Some("team".into()),
        };
        assert_eq!(owner.key(), "me@ghe.corp.com/team");
        assert_eq!(owner.login(), "team");
    }

    #[test]
    fn a_failed_creation_says_why_and_never_counts_as_published() {
        let temp = tempfile::tempdir().unwrap();
        // The folder can't be made: a file has its name.
        let dest = temp.path().join("taken");
        std::fs::write(&dest, "").unwrap();
        let published = Arc::new(AtomicBool::new(false));
        let (tx, _rx) = mpsc::unbounded();
        let result = crate::runtime::rt().block_on(create(
            "taken".into(),
            dest.clone(),
            None,
            published.clone(),
            tx,
        ));
        assert!(result.is_err());
        assert!(!published.load(Ordering::SeqCst));
        assert!(dest.is_file());
    }
}
