//! Projects created and cloned from a paired device (protocol 1.6,
//! docs/remote-control.md). A device gives up on a call after half a
//! minute and a clone can take many, so each runs as a job the device
//! follows by events, and finds again in `project.options` after a
//! reconnect. Projects go where the desktop last created one, and what the
//! desktop shows stays as it is.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

use futures::{
    StreamExt as _,
    channel::{mpsc, oneshot},
    future,
};
use remote_protocol::rpc::{self, ErrorCode, JobState, Reply};

use super::remote_peer::{RemoteReply, refuse};
use super::*;
use crate::{
    github::{self, Account, CloneOptions, Repo},
    project_create::{self, NewRepo, Owner, Prefs},
    remote::{self, RemoteDevice, RemoteResult},
    runtime::{on_tokio, on_tokio_cancellable},
};

/// Jobs remembered once they ended, so a device that was away hears how.
const ENDED: usize = 10;
/// Jobs running at the same time.
const RUNNING: usize = 3;
/// Repositories one answer lists.
const REPOS: usize = 100;
/// How long an account's repositories are searched without asking again.
const REPOS_FRESH: Duration = Duration::from_secs(120);
/// How long GitHub gets to list an account's organizations.
const ORGS_WAIT: Duration = Duration::from_secs(10);
/// Progress is sent at most this often.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct RemoteProjects {
    /// Oldest first.
    jobs: Vec<Job>,
    /// Device sessions that asked about projects: they hear of the jobs.
    /// Only a device that controls gets to ask.
    watchers: BTreeSet<u32>,
    /// Each account's repositories, by its label, and when they were read.
    repos: HashMap<String, (Instant, Vec<Repo>)>,
}

impl RemoteProjects {
    /// A device session ended, or (`None`) every one did.
    pub(super) fn closed(&mut self, channel: Option<u32>) {
        match channel {
            Some(channel) => {
                self.watchers.remove(&channel);
            }
            None => self.watchers.clear(),
        }
    }

    fn job(&mut self, id: &str) -> Option<&mut Job> {
        self.jobs.iter_mut().find(|j| j.view.id == id)
    }
}

struct Job {
    view: rpc::ProjectJob,
    device: RemoteDevice,
    /// The folder this job made, removed if it fails or is cancelled.
    made: PathBuf,
    /// Set once its GitHub repository exists: the folder then stays.
    published: Arc<AtomicBool>,
    /// The work; dropping it stops git.
    task: Option<Task<()>>,
    /// Being cancelled: what the work still reports is ignored.
    cancelled: bool,
}

/// What a job does once its folder is there.
enum Work {
    Create(Option<rpc::NewRepo>),
    Clone { account: String, repo: String },
}

impl Work {
    fn step(&self, name: &str) -> String {
        match self {
            Work::Create(_) => format!("Creating {name}…"),
            Work::Clone { repo, .. } => format!("Cloning {repo}…"),
        }
    }

    /// Does it in `dest`; what went wrong once the project was there, if
    /// anything. Runs on the tokio runtime.
    async fn run(
        self,
        name: String,
        dest: PathBuf,
        published: Arc<AtomicBool>,
        progress: mpsc::UnboundedSender<String>,
    ) -> anyhow::Result<Option<String>> {
        match self {
            Work::Create(github) => {
                let repo = match github {
                    Some(new) => Some(NewRepo {
                        owner: owner(&new.owner).await?,
                        private: new.private,
                    }),
                    None => None,
                };
                project_create::create(name, dest, repo, published, progress).await
            }
            Work::Clone { account, repo } => {
                let account = signed_in(&account).await?;
                let mut url = format!("https://{}/{repo}.git", account.host);
                if crate::clone_dialog::clones_over_ssh(&account)
                    && let Some(ssh) = github::ssh_url(&url)
                {
                    url = ssh;
                }
                let options = CloneOptions::default();
                github::clone(url, &dest, Some(account), options, progress).await?;
                Ok(None)
            }
        }
    }
}

/// The account called `label`, if `gh` is still signed in to it.
async fn signed_in(label: &str) -> anyhow::Result<Account> {
    github::list_accounts()
        .await?
        .into_iter()
        .find(|a| a.label() == label)
        .ok_or_else(|| anyhow::anyhow!("The computer isn't signed in to GitHub as {label}."))
}

/// The owner with this [`Owner::key`].
async fn owner(key: &str) -> anyhow::Result<Owner> {
    let accounts = github::list_accounts().await?;
    accounts
        .into_iter()
        .find_map(|account| {
            let label = account.label();
            let org = match key.strip_prefix(&label)? {
                "" => None,
                rest => Some(
                    rest.strip_prefix('/')
                        .filter(|o| github::valid_repo_name(o))?,
                ),
            };
            Some(Owner {
                org: org.map(str::to_string),
                account,
            })
        })
        .ok_or_else(|| anyhow::anyhow!("The computer isn't signed in to GitHub as {key}."))
}

/// Every account, each followed by its organizations.
async fn owners(accounts: &[Account]) -> Vec<Owner> {
    let orgs = accounts.iter().map(|account| async move {
        match tokio::time::timeout(ORGS_WAIT, github::list_orgs(account)).await {
            Ok(Ok(orgs)) => orgs,
            Ok(Err(err)) => {
                tracing::warn!("listing {}'s organizations: {err:#}", account.label());
                Vec::new()
            }
            Err(_) => Vec::new(),
        }
    });
    let orgs = future::join_all(orgs).await;
    accounts
        .iter()
        .zip(orgs)
        .flat_map(|(account, orgs)| {
            std::iter::once(None)
                .chain(orgs.into_iter().map(Some))
                .map(|org| Owner {
                    account: account.clone(),
                    org,
                })
        })
        .collect()
}

/// Whether `dir` is a clone of `repo` (`owner/name`).
fn is_clone_of(dir: &Path, repo: &str) -> bool {
    dir.join(".git").exists()
        && crate::git::git_stdout(dir, &["remote", "get-url", "origin"])
            .ok()
            .and_then(|url| github::repo_path(String::from_utf8_lossy(&url).trim()))
            .is_some_and(|(_, path)| path.eq_ignore_ascii_case(repo))
}

/// `owner/name`, both as GitHub writes them; the name.
fn repo_name(repo: &str) -> Option<&str> {
    let (owner, name) = repo.split_once('/')?;
    (github::valid_repo_name(owner) && github::valid_repo_name(name)).then_some(name)
}

/// The repositories whose name or description contains `query`, at most
/// [`REPOS`], and whether there are more.
fn matching(repos: &[Repo], query: &str) -> (Vec<rpc::RepoSummary>, bool) {
    let query = query.trim().to_lowercase();
    let mut found = repos.iter().filter(|r| {
        query.is_empty()
            || r.name_with_owner.to_lowercase().contains(&query)
            || r.description
                .as_deref()
                .is_some_and(|d| d.to_lowercase().contains(&query))
    });
    let listed = found
        .by_ref()
        .take(REPOS)
        .map(|r| rpc::RepoSummary {
            name: r.name_with_owner.clone(),
            description: r.description.clone().filter(|d| !d.is_empty()),
            private: r.is_private,
            pushed_at: r.pushed_at.map(|at| at.timestamp_millis()),
        })
        .collect();
    (listed, found.next().is_some())
}

/// Answers `call` once `work` did, with what `done` makes of it.
fn later<T: 'static>(
    work: impl Future<Output = T> + 'static,
    cx: &mut Context<Workspace>,
    done: impl FnOnce(&mut Workspace, T, &mut Context<Workspace>) -> RemoteResult + 'static,
) -> RemoteReply {
    let (reply, answer) = oneshot::channel();
    cx.spawn(async move |this, cx| {
        let outcome = work.await;
        let result = this
            .update(cx, |this, cx| done(this, outcome, cx))
            .unwrap_or_else(|_| refuse(ErrorCode::Unavailable, "Girard is closing."));
        reply.send(result).ok();
    })
    .detach();
    RemoteReply::Later(answer)
}

impl Workspace {
    /// What a new project can be created with, and the jobs. The device
    /// hears about the jobs from now on.
    pub(super) fn remote_project_options(
        &mut self,
        device: &RemoteDevice,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        self.remote.projects.watchers.insert(device.channel);
        let found = on_tokio(async {
            let accounts = github::list_accounts().await?;
            let owners = owners(&accounts).await;
            Ok((accounts, owners))
        });
        later(found, cx, |this, found, _| {
            let prefs = Prefs::load();
            let (accounts, owners, notice) = match found {
                Ok((accounts, owners)) => (accounts, owners, None),
                Err(err) => (Vec::new(), Vec::new(), Some(format!("{err:#}"))),
            };
            Ok(Reply::ProjectOptions(rpc::ProjectOptions {
                folder: this.projects_dir_name(),
                accounts: accounts.iter().map(Account::label).collect(),
                owner: prefs
                    .owner
                    .filter(|key| owners.iter().any(|o| o.key() == *key)),
                owners: owners
                    .iter()
                    .map(|o| rpc::RepoOwner {
                        id: o.key(),
                        label: o.label(),
                    })
                    .collect(),
                github: prefs.github,
                private: !prefs.public,
                notice,
                jobs: this
                    .remote
                    .projects
                    .jobs
                    .iter()
                    .map(|j| j.view.clone())
                    .collect(),
            }))
        })
    }

    /// The name of the folder projects go to: a device never sees paths.
    fn projects_dir_name(&self) -> String {
        store::folder_name(&self.projects_dir())
    }

    pub(super) fn remote_repos(
        &mut self,
        account: String,
        query: Option<String>,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let query = query.unwrap_or_default();
        if let Some((read, repos)) = self.remote.projects.repos.get(&account)
            && read.elapsed() < REPOS_FRESH
        {
            let (repos, more) = matching(repos, &query);
            return RemoteReply::Now(Ok(Reply::Repos { repos, more }));
        }
        let label = account.clone();
        let listed = on_tokio(async move { github::list_repos(&signed_in(&label).await?).await });
        later(listed, cx, move |this, listed, _| {
            let listed = listed.map_err(|err| (ErrorCode::Unavailable, format!("{err:#}")))?;
            let (repos, more) = matching(&listed, &query);
            this.remote
                .projects
                .repos
                .insert(account, (Instant::now(), listed));
            Ok(Reply::Repos { repos, more })
        })
    }

    pub(super) fn remote_project_create(
        &mut self,
        device: &RemoteDevice,
        name: String,
        github: Option<rpc::NewRepo>,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let name = name.trim().to_string();
        if !github::valid_repo_name(&name) {
            return refuse(ErrorCode::Invalid, project_create::BAD_NAME);
        }
        self.start_remote_project(device, name, Work::Create(github), cx)
    }

    /// Clones `repo`, or adds the clone of it that is already there.
    pub(super) fn remote_project_clone(
        &mut self,
        device: RemoteDevice,
        account: String,
        repo: String,
        cx: &mut Context<Self>,
    ) -> RemoteReply {
        let Some(name) = repo_name(&repo).map(str::to_string) else {
            return RemoteReply::Now(refuse(
                ErrorCode::Invalid,
                "Name the repository as owner/name.",
            ));
        };
        let dest = self.projects_dir().join(&name);
        if !dest.exists() {
            let work = Work::Clone { account, repo };
            return RemoteReply::Now(self.start_remote_project(&device, name, work, cx));
        }
        let (dir, wanted) = (dest.clone(), repo);
        let same = cx
            .background_executor()
            .spawn(async move { is_clone_of(&dir, &wanted) });
        later(same, cx, move |this, same, cx| {
            // A clone still under way isn't one to open yet.
            if !same || this.remote_job_in(&dest) {
                return Err(this.folder_taken(&name));
            }
            let job = this.push_remote_job(&device, name.clone(), "Adding it…".into(), dest, cx);
            // Not this job's folder to remove.
            this.finish_remote_project(&job.id, Ok(None), cx);
            Ok(Reply::ProjectJob { job })
        })
    }

    fn folder_taken(&self, name: &str) -> (ErrorCode, String) {
        (
            ErrorCode::Conflict,
            format!(
                "There's already a folder called {name} in {}.",
                self.projects_dir_name()
            ),
        )
    }

    /// Whether a job is writing to `dir`.
    fn remote_job_in(&self, dir: &Path) -> bool {
        self.remote
            .projects
            .jobs
            .iter()
            .any(|j| j.made == dir && matches!(j.view.state, JobState::Running { .. }))
    }

    /// Makes the folder and starts `work` in it.
    fn start_remote_project(
        &mut self,
        device: &RemoteDevice,
        name: String,
        work: Work,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        let running = self
            .remote
            .projects
            .jobs
            .iter()
            .filter(|j| matches!(j.view.state, JobState::Running { .. }))
            .count();
        if running >= RUNNING {
            return refuse(
                ErrorCode::Unavailable,
                "Wait for the projects being created to finish.",
            );
        }
        let parent = self.projects_dir();
        let dest = parent.join(&name);
        // Made here, and only if it wasn't there: whatever is removed later
        // is this job's own.
        let made = std::fs::create_dir_all(&parent).and_then(|()| std::fs::create_dir(&dest));
        if let Err(err) = made {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(self.folder_taken(&name));
            }
            return refuse(
                ErrorCode::Internal,
                format!("Couldn't create the folder: {err}"),
            );
        }
        let job = self.push_remote_job(device, name.clone(), work.step(&name), dest.clone(), cx);
        let id = job.id.clone();
        let Some(running) = self.remote.projects.job(&id) else {
            return refuse(ErrorCode::Internal, "The job didn't start.");
        };
        let published = running.published.clone();
        running.task = Some(cx.spawn(async move |this, cx| {
            let (tx, mut rx) = mpsc::unbounded::<String>();
            let result = {
                let work = on_tokio_cancellable(work.run(name, dest, published, tx));
                let progress = async {
                    while let Some(mut step) = rx.next().await {
                        // Git writes many lines a second: the last one will do.
                        while let Ok(newer) = rx.try_recv() {
                            step = newer;
                        }
                        this.update(cx, |this, cx| this.remote_project_step(&id, step, cx))
                            .ok();
                        cx.background_executor().timer(PROGRESS_EVERY).await;
                    }
                    future::pending::<()>().await
                };
                futures::pin_mut!(work, progress);
                match future::select(work, progress).await {
                    future::Either::Left((result, _)) => result,
                    future::Either::Right(_) => return,
                }
            };
            this.update(cx, |this, cx| this.finish_remote_project(&id, result, cx))
                .ok();
        }));
        Ok(Reply::ProjectJob { job })
    }

    /// Adds a running job and forgets the oldest ended ones.
    fn push_remote_job(
        &mut self,
        device: &RemoteDevice,
        name: String,
        step: String,
        made: PathBuf,
        cx: &mut Context<Self>,
    ) -> rpc::ProjectJob {
        let projects = &mut self.remote.projects;
        projects.watchers.insert(device.channel);
        let view = rpc::ProjectJob {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            state: JobState::Running { step },
        };
        projects.jobs.push(Job {
            view: view.clone(),
            device: device.clone(),
            made,
            published: Arc::default(),
            task: None,
            cancelled: false,
        });
        let ended = |j: &Job| !matches!(j.view.state, JobState::Running { .. });
        while projects.jobs.iter().filter(|j| ended(j)).count() > ENDED {
            let oldest = projects.jobs.iter().position(ended);
            projects.jobs.remove(oldest.unwrap_or_default());
        }
        self.send_remote_job(&view, cx);
        view
    }

    fn remote_project_step(&mut self, id: &str, step: String, cx: &mut Context<Self>) {
        let step = self.without_paths(&step);
        let Some(job) = self.remote.projects.job(id).filter(|j| !j.cancelled) else {
            return;
        };
        if matches!(job.view.state, JobState::Running { .. }) {
            job.view.state = JobState::Running { step };
            let view = job.view.clone();
            self.send_remote_job(&view, cx);
        }
    }

    /// What git or the system said, with the projects folder by its name.
    fn without_paths(&self, text: &str) -> String {
        text.replace(
            &*self.projects_dir().to_string_lossy(),
            &self.projects_dir_name(),
        )
    }

    /// The work ended: adds the project, or removes what it left.
    fn finish_remote_project(
        &mut self,
        id: &str,
        result: anyhow::Result<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.remote.projects.job(id).filter(|j| !j.cancelled) else {
            return;
        };
        let (name, dest) = (job.view.name.clone(), job.made.clone());
        match result {
            Ok(warning) => {
                let (handle, this, id) =
                    (self.window_handle, cx.entity().downgrade(), id.to_string());
                // Its Orchestrator needs the window, which this may run in.
                cx.defer(move |cx| {
                    let registered = handle.update(cx, |_, window, cx| {
                        this.update(cx, |this, cx| this.register_project(name, dest, window, cx))
                            .ok()
                    });
                    this.update(cx, |this, cx| {
                        let state = match registered.ok().flatten() {
                            Some(project_id) => JobState::Done {
                                project_id,
                                warning: warning.map(|w| this.without_paths(&w)),
                            },
                            None => JobState::Failed {
                                message: "It's there, but Girard's window closed before it \
was added."
                                    .into(),
                            },
                        };
                        this.end_remote_project(&id, state, cx);
                    })
                    .ok();
                });
            }
            Err(err) => {
                let message = self.without_paths(&format!("{err:#}"));
                self.fail_remote_project(id, message, Duration::ZERO, cx);
            }
        }
    }

    /// Removes the folder job `id` made, after `delay`, and then says it
    /// failed, so its name is free again by then. The folder stays when its
    /// GitHub repository exists.
    fn fail_remote_project(
        &mut self,
        id: &str,
        mut message: String,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        let Some(job) = self.remote.projects.job(id) else {
            return;
        };
        let dir = job.made.clone();
        let keep = job.published.load(Ordering::SeqCst);
        if keep {
            message.push_str(KEPT);
        }
        let id = id.to_string();
        job.task = Some(cx.spawn(async move |this, cx| {
            if !keep {
                cx.background_executor().timer(delay).await;
                cx.background_executor()
                    .spawn(async move {
                        if let Err(err) = std::fs::remove_dir_all(&dir) {
                            tracing::warn!("removing {}: {err}", dir.display());
                        }
                    })
                    .await;
            }
            this.update(cx, |this, cx| {
                this.end_remote_project(&id, JobState::Failed { message }, cx)
            })
            .ok();
        }));
    }

    fn end_remote_project(&mut self, id: &str, state: JobState, cx: &mut Context<Self>) {
        let Some(job) = self.remote.projects.job(id) else {
            return;
        };
        job.view.state = state;
        job.task = None;
        let (view, device) = (job.view.clone(), job.device.clone());
        let what = match &view.state {
            JobState::Done { .. } => "Created a project",
            _ => "Couldn't create a project",
        };
        self.remote_log(&device, what, &view.name, None, None, cx);
        // The project itself first, so a device can open it at once.
        self.send_remote_changes(cx);
        self.send_remote_job(&view, cx);
    }

    /// Stops a job and removes what it made.
    pub(super) fn remote_project_cancel(
        &mut self,
        device: &RemoteDevice,
        id: &str,
        cx: &mut Context<Self>,
    ) -> RemoteResult {
        self.remote.projects.watchers.insert(device.channel);
        let Some(job) = self.remote.projects.job(id) else {
            return refuse(ErrorCode::NotFound, "There's no such job.");
        };
        if !matches!(job.view.state, JobState::Running { .. }) || job.task.is_none() {
            return refuse(ErrorCode::Conflict, "It has already ended.");
        }
        if job.cancelled {
            return Ok(Reply::Done);
        }
        job.cancelled = true;
        // Dropping the work stops git, which gets a moment to let go.
        job.task = None;
        job.view.state = JobState::Running {
            step: "Cancelling…".into(),
        };
        let view = job.view.clone();
        self.send_remote_job(&view, cx);
        self.fail_remote_project(id, "Cancelled.".into(), project_create::LET_GO, cx);
        self.remote_log(device, "Cancelled a project", &view.name, None, None, cx);
        Ok(Reply::Done)
    }

    fn send_remote_job(&self, job: &rpc::ProjectJob, cx: &App) {
        let Some(hub) = crate::hub::try_get::<remote::RemoteHub>(cx) else {
            return;
        };
        let hub = hub.read(cx);
        for channel in &self.remote.projects.watchers {
            hub.send_event(*channel, rpc::Event::ProjectJob { job: job.clone() });
        }
    }
}

/// Added to why a job ended when its folder stays.
const KEPT: &str = " Its GitHub repository was already created, so its folder stays.";

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn repositories_are_named_as_github_does() {
        assert_eq!(repo_name("acme/web.site"), Some("web.site"));
        for bad in [
            "website", "acme/", "/x", "a/b/c", "acme/..", "acme/-x", "a b/c", "-a/b",
        ] {
            assert_eq!(repo_name(bad), None, "{bad}");
        }
    }

    #[::core::prelude::v1::test]
    fn repositories_match_by_name_and_description() {
        let repo = |name: &str, description: &str| Repo {
            name_with_owner: name.into(),
            description: Some(description.into()),
            is_private: true,
            pushed_at: None,
            clone_url: String::new(),
            ssh_url: String::new(),
        };
        let mut repos = vec![repo("acme/Website", ""), repo("me/dots", "My websites")];
        let (found, more) = matching(&repos, " WEBSITE ");
        assert_eq!((found.len(), more), (2, false));
        assert_eq!(found[0].description, None);
        assert_eq!(matching(&repos, "dots").0.len(), 1);
        repos.extend((0..REPOS).map(|i| repo(&format!("me/r{i}"), "")));
        let (found, more) = matching(&repos, "");
        assert_eq!((found.len(), more), (REPOS, true));
    }
}
