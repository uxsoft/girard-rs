//! The GitHub issues a project's tickets are synced with, through `gh`.
//! Blocking: call from the background executor, never the tokio runtime.
use super::*;
use crate::github::{self, ApiAuth};
use serde_json::Value;

/// Marks the issues on the board.
pub const LABEL: &str = "girard";
const STAGE_PREFIX: &str = "girard:";
/// [`LABEL`] as Wisp named it, with its stage labels after the same prefix.
/// Read like Girard's own; writes replace them.
const LEGACY_LABEL: &str = "wisp";
const LEGACY_STAGE_PREFIX: &str = "wisp:";
/// Label names and colors Girard creates.
const LABELS: [(&str, &str); 6] = [
    (LABEL, "e8590c"),
    ("girard:todo", "ededed"),
    ("girard:planning", "c5def5"),
    ("girard:in-progress", "fbca04"),
    ("girard:code-review", "5319e7"),
    ("girard:merge", "0e8a16"),
];

/// A stage's label; Done closes the issue instead.
pub fn stage_label(stage: Stage) -> Option<&'static str> {
    Some(match stage {
        Stage::Todo => "girard:todo",
        Stage::Planning => "girard:planning",
        Stage::InProgress => "girard:in-progress",
        Stage::CodeReview => "girard:code-review",
        Stage::Merge => "girard:merge",
        Stage::Done => return None,
    })
}

/// Girard's name for `label`, which Wisp may have named.
fn current_name(label: &str) -> std::borrow::Cow<'_, str> {
    if label == LEGACY_LABEL {
        LABEL.into()
    } else if let Some(stage) = label.strip_prefix(LEGACY_STAGE_PREFIX) {
        format!("{STAGE_PREFIX}{stage}").into()
    } else {
        label.into()
    }
}

/// Whether `label` is one of Wisp's, which Girard's replace.
fn is_legacy(label: &str) -> bool {
    label == LEGACY_LABEL || label.starts_with(LEGACY_STAGE_PREFIX)
}

/// The furthest stage `labels` name; To Do without one.
pub fn stage_of(labels: &[String]) -> Stage {
    labels
        .iter()
        .filter_map(|label| {
            let label = current_name(label);
            Stage::ALL
                .into_iter()
                .find(|s| stage_label(*s) == Some(&*label))
        })
        .max_by_key(|stage| stage.index())
        .unwrap_or(Stage::Todo)
}

/// `existing` with its stage label set to `stage`'s, and [`LABEL`].
pub fn labels_for(existing: &[String], stage: Stage) -> Vec<String> {
    let mut labels: Vec<String> = existing
        .iter()
        .filter(|l| *l != LABEL && !l.starts_with(STAGE_PREFIX) && !is_legacy(l))
        .cloned()
        .collect();
    labels.push(LABEL.into());
    labels.extend(stage_label(stage).map(str::to_owned));
    labels
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub closed: bool,
}

impl Issue {
    /// `None` for pull requests, which the issues API lists too.
    fn parse(value: &Value) -> Option<Self> {
        if value.get("pull_request").is_some() {
            return None;
        }
        let text = |key: &str| value[key].as_str().unwrap_or_default().to_owned();
        Some(Self {
            number: value["number"].as_u64()?,
            url: text("html_url"),
            title: text("title"),
            body: text("body").replace("\r\n", "\n"),
            labels: value["labels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["name"].as_str().map(str::to_owned))
                .collect(),
            closed: value["state"] == "closed",
        })
    }

    /// Whether the issue is on the board.
    pub fn labelled(&self) -> bool {
        self.labels.iter().any(|l| current_name(l) == LABEL)
    }

    /// Whether the issue carries labels as Wisp named them.
    pub fn legacy_labelled(&self) -> bool {
        self.labels.iter().any(|l| is_legacy(l))
    }

    pub fn stage(&self) -> Stage {
        stage_of(&self.labels)
    }

    /// The link recording this issue as seen now.
    pub fn link(&self) -> IssueLink {
        IssueLink {
            number: self.number,
            url: self.url.clone(),
            title: self.title.clone(),
            body: self.body.clone(),
            stage: self.stage(),
            closed: self.closed || !self.labelled(),
        }
    }
}

/// Changes to an issue; `None` leaves a field as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    pub title: Option<String>,
    pub body: Option<String>,
    pub labels: Option<Vec<String>>,
    /// Close it: as completed, else as not planned.
    pub close: Option<bool>,
}

/// Whether `error` is GitHub saying the issue doesn't exist (any more).
fn gone(error: &anyhow::Error) -> bool {
    let message = format!("{error:#}");
    message.contains("HTTP 404") || message.contains("HTTP 410")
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

    /// `owner/repo`.
    pub fn path(&self) -> &str {
        &self.path
    }

    fn call(&self, method: &str, path: &str, fields: &[(&str, String)]) -> Result<Value> {
        let out = crate::runtime::rt().block_on(github::api(&self.auth, method, path, fields))?;
        Ok(serde_json::from_slice(&out)?)
    }

    /// Creates Girard's labels the repository lacks, renaming Wisp's
    /// instead where it has those, so their issues carry Girard's.
    pub fn ensure_labels(&self) -> Result<()> {
        let pages = crate::runtime::rt().block_on(github::api_pages(
            &self.auth,
            &format!("repos/{}/labels?per_page=100", self.path),
        ))?;
        let pages: Vec<Vec<Value>> = serde_json::from_slice(&pages)?;
        let existing: Vec<&str> = pages
            .iter()
            .flatten()
            .filter_map(|l| l["name"].as_str())
            .collect();
        for (name, color) in LABELS {
            if existing.contains(&name) {
                continue;
            }
            let legacy = name.replacen(LABEL, LEGACY_LABEL, 1);
            if existing.contains(&legacy.as_str()) {
                let result = self.call(
                    "PATCH",
                    &format!("repos/{}/labels/{legacy}", self.path),
                    &[("new_name", name.into())],
                );
                match result {
                    // Another computer renamed it meanwhile.
                    Err(error) if gone(&error) => {}
                    result => {
                        result.with_context(|| format!("Renaming label {legacy}"))?;
                        continue;
                    }
                }
            }
            let result = self.call(
                "POST",
                &format!("repos/{}/labels", self.path),
                &[("name", name.into()), ("color", color.into())],
            );
            match result {
                // Another computer created it meanwhile.
                Err(error) if format!("{error:#}").contains("HTTP 422") => {}
                result => {
                    result.with_context(|| format!("Creating label {name}"))?;
                }
            }
        }
        Ok(())
    }

    /// The open issues labelled [`LABEL`].
    pub fn list_open(&self) -> Result<Vec<Issue>> {
        let pages = crate::runtime::rt().block_on(github::api_pages(
            &self.auth,
            &format!(
                "repos/{}/issues?labels={LABEL}&state=open&per_page=100",
                self.path
            ),
        ))?;
        let pages: Vec<Vec<Value>> = serde_json::from_slice(&pages)?;
        Ok(pages.iter().flatten().filter_map(Issue::parse).collect())
    }

    /// Issue `number`; `None` when it was deleted or moved away.
    pub fn get(&self, number: u64) -> Result<Option<Issue>> {
        match self.call("GET", &format!("repos/{}/issues/{number}", self.path), &[]) {
            Ok(value) => Ok(Issue::parse(&value)),
            Err(error) if gone(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn create(&self, title: &str, body: &str, labels: &[String]) -> Result<Issue> {
        let mut fields = vec![("title", title.to_owned()), ("body", body.to_owned())];
        fields.extend(labels.iter().map(|l| ("labels[]", l.clone())));
        let value = self.call("POST", &format!("repos/{}/issues", self.path), &fields)?;
        Issue::parse(&value).context("GitHub returned no issue")
    }

    pub fn update(&self, number: u64, change: &Change) -> Result<Issue> {
        let mut fields = vec![];
        if let Some(title) = &change.title {
            fields.push(("title", title.clone()));
        }
        if let Some(body) = &change.body {
            fields.push(("body", body.clone()));
        }
        if let Some(labels) = &change.labels {
            fields.extend(labels.iter().map(|l| ("labels[]", l.clone())));
        }
        if let Some(completed) = change.close {
            fields.push(("state", "closed".into()));
            fields.push((
                "state_reason",
                if completed {
                    "completed"
                } else {
                    "not_planned"
                }
                .into(),
            ));
        }
        let value = self.call(
            "PATCH",
            &format!("repos/{}/issues/{number}", self.path),
            &fields,
        )?;
        Issue::parse(&value).context("GitHub returned no issue")
    }
}

/// The outcome of claiming a To Do ticket's issue for planning here.
pub enum Claim {
    /// Labelled as planning; the issue as it is now.
    Claimed(Issue),
    /// Another computer started it, or it was closed.
    Taken(Issue),
    /// GitHub couldn't be asked; planning goes ahead and the next sync
    /// catches up.
    Unavailable(anyhow::Error),
}

/// Marks issue `number` as planning unless another computer got there first.
pub fn claim(project: &ProjectRecord, number: u64) -> Claim {
    let attempt = || -> Result<Claim> {
        let repo = Repo::open(project)?;
        let Some(issue) = repo.get(number)? else {
            bail!("Issue #{number} no longer exists");
        };
        if issue.closed || !issue.labelled() || issue.stage() != Stage::Todo {
            return Ok(Claim::Taken(issue));
        }
        let change = Change {
            labels: Some(labels_for(&issue.labels, Stage::Planning)),
            ..Default::default()
        };
        Ok(Claim::Claimed(repo.update(number, &change)?))
    };
    attempt().unwrap_or_else(Claim::Unavailable)
}

/// Closes a deleted ticket's issue as not planned; gone already is fine.
pub fn close_deleted(project: &ProjectRecord, number: u64) -> Result<()> {
    let repo = Repo::open(project)?;
    let change = Change {
        close: Some(false),
        ..Default::default()
    };
    match repo.update(number, &change) {
        Err(error) if gone(&error) => Ok(()),
        result => result.map(drop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn stages_come_from_labels() {
        assert_eq!(stage_of(&labels(&["bug", "girard"])), Stage::Todo);
        assert_eq!(
            stage_of(&labels(&["girard", "girard:planning"])),
            Stage::Planning
        );
        // A stray older label doesn't move a ticket back.
        assert_eq!(
            stage_of(&labels(&["girard:merge", "girard:todo"])),
            Stage::Merge
        );
        assert_eq!(
            stage_of(&labels(&["girard:in-progress", "girard:code-review"])),
            Stage::CodeReview
        );
        for stage in Stage::ALL {
            if let Some(label) = stage_label(stage) {
                assert_eq!(stage_of(&labels(&[label])), stage);
            }
        }
        // As Wisp named them.
        assert_eq!(
            stage_of(&labels(&["wisp", "wisp:in-progress"])),
            Stage::InProgress
        );
    }

    #[test]
    fn labels_keep_others_and_hold_one_stage() {
        let existing = labels(&["bug", "girard:todo", "girard", "girard:planning", "ui"]);
        assert_eq!(
            labels_for(&existing, Stage::InProgress),
            labels(&["bug", "ui", "girard", "girard:in-progress"])
        );
        assert_eq!(
            labels_for(&labels(&["bug"]), Stage::Done),
            labels(&["bug", "girard"])
        );
        assert_eq!(
            labels_for(&labels(&["wisp", "bug", "wisp:merge"]), Stage::Merge),
            labels(&["bug", "girard", "girard:merge"])
        );
    }

    #[test]
    fn parses_issues_and_skips_pull_requests() {
        let issue = serde_json::json!({
            "number": 7,
            "html_url": "https://github.com/o/r/issues/7",
            "title": "Fix it",
            "body": "Line\r\nnext",
            "state": "open",
            "labels": [{ "name": "girard" }, { "name": "girard:planning" }],
        });
        let parsed = Issue::parse(&issue).unwrap();
        assert_eq!(parsed.body, "Line\nnext");
        assert_eq!(parsed.stage(), Stage::Planning);
        assert!(parsed.labelled() && !parsed.closed);
        let link = parsed.link();
        assert_eq!(
            (link.number, link.stage, link.closed),
            (7, Stage::Planning, false)
        );

        let mut closed = issue.clone();
        closed["state"] = "closed".into();
        closed["body"] = Value::Null;
        let closed = Issue::parse(&closed).unwrap();
        assert!(closed.closed && closed.link().closed && closed.body.is_empty());

        let mut pull = issue;
        pull["pull_request"] = serde_json::json!({});
        assert!(Issue::parse(&pull).is_none());
    }

    /// Read-only, against this checkout's `origin`:
    /// `cargo test -p girard -- --ignored reads_this_repository`
    #[test]
    #[ignore = "needs network, gh and a GitHub origin"]
    fn reads_this_repository() {
        let checkout = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let project = ProjectRecord::new("girard".into(), checkout.into());
        let repo = Repo::open(&project).unwrap();
        assert!(repo.path().contains('/'));
        assert!(repo.list_open().unwrap().iter().all(Issue::labelled));
        assert_eq!(repo.get(999_999_999).unwrap(), None);
    }
}
