//! The GitHub pull requests tickets merge through, through `gh`.
//! Blocking: call from the background executor, never the tokio runtime.
use super::*;
use crate::github::{self, ApiAuth};
use serde_json::Value;

/// A pull request as GitHub has it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pull {
    pub link: PullRequest,
    pub draft: bool,
    pub state: PullState,
    /// The commit its branch points at.
    pub head_sha: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullState {
    Open,
    /// Merged as this commit on the base branch.
    Merged(String),
    Closed,
}

impl Pull {
    fn parse(value: &Value) -> Option<Self> {
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
        let state = if value["merged"].as_bool() == Some(true) || !value["merged_at"].is_null() {
            PullState::Merged(text("merge_commit_sha"))
        } else if value["state"] == "closed" {
            PullState::Closed
        } else {
            PullState::Open
        };
        Some(Self {
            link: PullRequest {
                number: value["number"].as_u64()?,
                url: text("html_url"),
                node_id: text("node_id"),
            },
            draft: value["draft"].as_bool().unwrap_or(false),
            state,
            head_sha: value["head"]["sha"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

/// A pull request's checks, as far as they have run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checks {
    Pending,
    Passed,
    /// The names of the checks that failed.
    Failed(Vec<String>),
}

/// The pull request requests a ticket's merge makes; [`Repo`] sends them to
/// GitHub.
pub trait PullRequests {
    /// Pull request `number`; `None` when it doesn't exist.
    fn get(&self, number: u64) -> Result<Option<Pull>>;
    /// The open pull request from `branch` of this repository, if any.
    fn find_open(&self, branch: &str) -> Result<Option<Pull>>;
    fn create(&self, new: &NewPull) -> Result<Pull>;
    fn mark_ready(&self, pull: &PullRequest) -> Result<()>;
    fn checks(&self, sha: &str) -> Result<Checks>;
    /// Squash-merges pull request `number` if its branch is still at `sha`;
    /// the commit it made on the base branch.
    fn merge_squash(&self, number: u64, sha: &str, title: &str) -> Result<String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewPull {
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    pub draft: bool,
}

/// A project's GitHub repository, with the account to call it as.
pub struct Repo {
    auth: ApiAuth,
    path: String,
}

impl Repo {
    pub fn open(project: &ProjectRecord) -> Result<Self> {
        let (auth, path) =
            crate::runtime::rt().block_on(github::repo_auth(&project.path, &project.remote))?;
        Ok(Self { auth, path })
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        fields: &[(&str, String)],
        typed: &[(&str, String)],
    ) -> Result<Value> {
        let out = crate::runtime::rt()
            .block_on(github::api_typed(&self.auth, method, path, fields, typed))?;
        Ok(serde_json::from_slice(&out)?)
    }

    fn pages(&self, path: &str) -> Result<Vec<Value>> {
        let pages = crate::runtime::rt().block_on(github::api_pages(&self.auth, path))?;
        Ok(serde_json::from_slice(&pages)?)
    }
}

impl PullRequests for Repo {
    fn get(&self, number: u64) -> Result<Option<Pull>> {
        match self.call(
            "GET",
            &format!("repos/{}/pulls/{number}", self.path),
            &[],
            &[],
        ) {
            Ok(value) => Ok(Pull::parse(&value)),
            Err(error) if format!("{error:#}").contains("HTTP 404") => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn find_open(&self, branch: &str) -> Result<Option<Pull>> {
        let owner = self.path.split('/').next().unwrap_or_default();
        let value = self.call(
            "GET",
            &format!(
                "repos/{}/pulls?head={owner}:{branch}&state=open&per_page=1",
                self.path
            ),
            &[],
            &[],
        )?;
        Ok(value
            .as_array()
            .and_then(|a| a.first())
            .and_then(Pull::parse))
    }

    fn create(&self, new: &NewPull) -> Result<Pull> {
        let value = self.call(
            "POST",
            &format!("repos/{}/pulls", self.path),
            &[
                ("title", new.title.clone()),
                ("body", new.body.clone()),
                ("head", new.head.clone()),
                ("base", new.base.clone()),
            ],
            &[("draft", new.draft.to_string())],
        )?;
        Pull::parse(&value).context("GitHub returned no pull request")
    }

    fn mark_ready(&self, pull: &PullRequest) -> Result<()> {
        self.call(
            "POST",
            "graphql",
            &[
                (
                    "query",
                    "mutation($id: ID!) { markPullRequestReadyForReview(input: {pullRequestId: $id}) { pullRequest { isDraft } } }".into(),
                ),
                ("id", pull.node_id.clone()),
            ],
            &[],
        )
        .map(drop)
    }

    fn checks(&self, sha: &str) -> Result<Checks> {
        let runs = self.pages(&format!(
            "repos/{}/commits/{sha}/check-runs?per_page=100",
            self.path
        ))?;
        let status = self.call(
            "GET",
            &format!("repos/{}/commits/{sha}/status", self.path),
            &[],
            &[],
        )?;
        Ok(evaluate_checks(&runs, &status))
    }

    fn merge_squash(&self, number: u64, sha: &str, title: &str) -> Result<String> {
        let value = self.call(
            "PUT",
            &format!("repos/{}/pulls/{number}/merge", self.path),
            &merge_fields(number, sha, title),
            &[],
        )?;
        value["sha"]
            .as_str()
            .map(str::to_owned)
            .context("GitHub returned no merge commit")
    }
}

/// The fields of a squash merge of pull request `number` at `sha`.
pub fn merge_fields(number: u64, sha: &str, title: &str) -> Vec<(&'static str, String)> {
    vec![
        ("merge_method", "squash".into()),
        ("sha", sha.into()),
        ("commit_title", format!("{title} (#{number})")),
    ]
}

/// The checks of a commit from its check-run pages and combined status:
/// failed when any failed, pending while any still runs, else passed (also
/// when there are none).
pub fn evaluate_checks(run_pages: &[Value], status: &Value) -> Checks {
    const FAILED: [&str; 5] = [
        "failure",
        "cancelled",
        "timed_out",
        "action_required",
        "startup_failure",
    ];
    let mut failed = vec![];
    let mut pending = false;
    for run in run_pages
        .iter()
        .filter_map(|page| page["check_runs"].as_array())
        .flatten()
    {
        let name = run["name"].as_str().unwrap_or("check").to_owned();
        if run["status"] != "completed" {
            pending = true;
        } else if FAILED.contains(&run["conclusion"].as_str().unwrap_or_default()) {
            failed.push(name);
        }
    }
    // The combined state is "pending" when there are no statuses at all.
    for status in status["statuses"].as_array().into_iter().flatten() {
        let name = status["context"].as_str().unwrap_or("status").to_owned();
        match status["state"].as_str().unwrap_or_default() {
            "failure" | "error" => failed.push(name),
            "pending" => pending = true,
            _ => {}
        }
    }
    if !failed.is_empty() {
        failed.dedup();
        Checks::Failed(failed)
    } else if pending {
        Checks::Pending
    } else {
        Checks::Passed
    }
}

/// The description of `ticket`'s pull request.
pub fn body(ticket: &Ticket, plan: Option<&str>) -> String {
    let mut out = ticket.prompt.trim().to_string();
    if let Some(plan) = plan.map(str::trim).filter(|p| !p.is_empty()) {
        out.push_str("\n\n<details>\n<summary>Approved plan</summary>\n\n");
        out.push_str(plan);
        out.push_str("\n\n</details>");
    }
    if let Some(issue) = &ticket.issue {
        out.push_str(&format!("\n\nCloses #{}", issue.number));
    }
    out.push_str(
        "\n\n---\nManaged by Girard: it merges this pull request when the ticket moves to Merging.",
    );
    out.trim_start().to_string()
}

/// `ticket`'s open or merged pull request: the one it has, else an open one
/// from its branch, else a new one into `base`.
pub fn ensure(
    api: &dyn PullRequests,
    ticket: &Ticket,
    base: &str,
    plan: Option<&str>,
    draft: bool,
) -> Result<Pull> {
    if let Some(link) = &ticket.pull_request
        && let Some(pull) = api.get(link.number)?
        && pull.state != PullState::Closed
    {
        return Ok(pull);
    }
    if let Some(pull) = api.find_open(&ticket.branch)? {
        return Ok(pull);
    }
    api.create(&NewPull {
        title: ticket.title.clone(),
        body: body(ticket, plan),
        head: ticket.branch.clone(),
        base: base.into(),
        draft,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(name: &str, status: &str, conclusion: Option<&str>) -> Value {
        json!({"name": name, "status": status, "conclusion": conclusion})
    }

    #[test]
    fn checks_fail_then_wait_then_pass() {
        let none = json!({"state": "pending", "statuses": []});
        assert_eq!(evaluate_checks(&[], &none), Checks::Passed);
        let pages = [
            json!({"check_runs": [run("build", "completed", Some("success")), run("lint", "completed", Some("skipped"))]}),
            json!({"check_runs": [run("test", "in_progress", None)]}),
        ];
        assert_eq!(evaluate_checks(&pages, &none), Checks::Pending);
        let pages = [json!({"check_runs": [
            run("build", "completed", Some("failure")),
            run("test", "queued", None),
            run("e2e", "completed", Some("timed_out")),
        ]})];
        assert_eq!(
            evaluate_checks(&pages, &none),
            Checks::Failed(vec!["build".into(), "e2e".into()])
        );
        let status = json!({"state": "failure", "statuses": [
            {"context": "ci/legacy", "state": "error"},
            {"context": "ci/ok", "state": "success"},
        ]});
        assert_eq!(
            evaluate_checks(&[], &status),
            Checks::Failed(vec!["ci/legacy".into()])
        );
        let status =
            json!({"state": "pending", "statuses": [{"context": "ci", "state": "pending"}]});
        assert_eq!(evaluate_checks(&[], &status), Checks::Pending);
    }

    #[test]
    fn body_has_the_request_plan_and_issue() {
        let project = ProjectRecord::new("P".into(), "/p".into());
        let mut ticket = Ticket::new(
            &project,
            "T".into(),
            "Do it\n".into(),
            crate::store::AgentSetup::default(),
        );
        let plain = body(&ticket, None);
        assert!(plain.starts_with("Do it\n\n---\nManaged by Girard"));
        assert!(!plain.contains("Closes"));
        ticket.issue = Some(IssueLink {
            number: 7,
            url: String::new(),
            title: "T".into(),
            body: String::new(),
            stage: Stage::InProgress,
            closed: false,
        });
        let full = body(&ticket, Some("1. Step\n"));
        assert!(full.contains("<summary>Approved plan</summary>\n\n1. Step\n\n</details>"));
        assert!(full.contains("\n\nCloses #7\n\n---\n"));
    }

    #[test]
    fn squash_merges_at_the_pushed_commit() {
        assert_eq!(
            merge_fields(12, "abc", "Add feature"),
            vec![
                ("merge_method", "squash".to_string()),
                ("sha", "abc".to_string()),
                ("commit_title", "Add feature (#12)".to_string()),
            ]
        );
    }

    #[test]
    fn parses_pull_states() {
        let open = json!({"number": 3, "html_url": "u", "node_id": "n", "draft": true, "state": "open", "merged_at": null, "head": {"sha": "h"}});
        let pull = Pull::parse(&open).unwrap();
        assert_eq!(pull.state, PullState::Open);
        assert!(pull.draft);
        assert_eq!(pull.head_sha, "h");
        let merged = json!({"number": 3, "state": "closed", "merged_at": "2026-01-01T00:00:00Z", "merge_commit_sha": "m"});
        assert_eq!(
            Pull::parse(&merged).unwrap().state,
            PullState::Merged("m".into())
        );
        let closed = json!({"number": 3, "state": "closed", "merged_at": null});
        assert_eq!(Pull::parse(&closed).unwrap().state, PullState::Closed);
    }

    /// Read-only, against this checkout's `origin`:
    /// `cargo test -p girard -- --ignored reads_pull_requests`
    #[test]
    #[ignore = "needs network, gh and a GitHub origin"]
    fn reads_pull_requests() {
        let checkout = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let project = ProjectRecord::new("girard".into(), checkout.into());
        let repo = Repo::open(&project).unwrap();
        assert_eq!(repo.find_open("girard/no-such-branch").unwrap(), None);
        assert_eq!(repo.get(999_999_999).unwrap(), None);
    }
}
