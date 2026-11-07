//! Reconciles a project's tickets with its GitHub issues. Deciding what
//! changes is pure; [`fetch`] and [`write`] talk to GitHub and block.
use super::issues::{Change, Issue, Repo, labels_for};
use super::*;
use std::collections::{HashMap, HashSet};

/// The project's issues as GitHub has them now.
#[derive(Debug, Default)]
pub struct Remote {
    /// The open issues labelled `girard`.
    pub open: Vec<Issue>,
    /// Issues of [`watched`] tickets missing from `open`, looked up one by
    /// one; `None` when gone.
    pub fetched: HashMap<u64, Option<Issue>>,
}

/// The issues of the project's own tickets that are still to follow: not
/// Done, not mirrors, not detached.
pub fn watched(project_id: &str, tickets: &[Ticket]) -> Vec<u64> {
    tickets
        .iter()
        .filter(|t| t.project_id == project_id && !t.remote && t.stage != Stage::Done)
        .filter_map(|t| t.issue.as_ref().filter(|link| !link.closed))
        .map(|link| link.number)
        .collect()
}

pub fn fetch(repo: &Repo, watched: &[u64]) -> Result<Remote> {
    let open = repo.list_open()?;
    let mut fetched = HashMap::new();
    for &number in watched {
        if !open.iter().any(|issue| issue.number == number) {
            fetched.insert(number, repo.get(number)?);
        }
    }
    Ok(Remote { open, fetched })
}

/// A change to make on GitHub for a ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Write {
    Create {
        ticket: String,
        title: String,
        body: String,
        labels: Vec<String>,
    },
    Update {
        ticket: String,
        number: u64,
        change: Change,
    },
}

impl Write {
    pub fn ticket(&self) -> &str {
        match self {
            Self::Create { ticket, .. } | Self::Update { ticket, .. } => ticket,
        }
    }
}

/// Makes `writes`, each on its own: one failing doesn't stop the rest.
pub fn write(repo: &Repo, writes: Vec<Write>) -> Vec<(Write, Result<Issue>)> {
    writes
        .into_iter()
        .map(|write| {
            let result = match &write {
                Write::Create {
                    title,
                    body,
                    labels,
                    ..
                } => repo.create(title, body, labels),
                Write::Update { number, change, .. } => repo.update(*number, change),
            };
            (write, result)
        })
        .collect()
}

/// What a sync changes, here and on GitHub.
#[derive(Debug, Default)]
pub struct Plan {
    /// Tickets changed in place.
    pub changed: Vec<Ticket>,
    /// Tickets for issues no ticket here has.
    pub imported: Vec<Ticket>,
    /// Tickets whose issue went away.
    pub removed: Vec<String>,
    pub writes: Vec<Write>,
}

/// Brings the project's tickets and `remote` together. Tickets that are
/// `busy` with an operation or being deleted are left alone; `defaults` set
/// up imported tickets.
pub fn plan(
    project: &ProjectRecord,
    tickets: &[Ticket],
    busy: &HashSet<String>,
    remote: &Remote,
    defaults: &AgentSetup,
) -> Plan {
    let mut plan = Plan::default();
    let tickets: Vec<&Ticket> = tickets
        .iter()
        .filter(|t| t.project_id == project.id)
        .collect();
    let linked: HashSet<u64> = tickets
        .iter()
        .filter_map(|t| t.issue.as_ref().map(|link| link.number))
        .collect();
    for ticket in tickets {
        if ticket.deletion_pending || busy.contains(&ticket.id) {
            continue;
        }
        let Some(link) = &ticket.issue else {
            if ticket.remote {
                plan.removed.push(ticket.id.clone());
            } else if ticket.stage != Stage::Done {
                plan.writes.push(Write::Create {
                    ticket: ticket.id.clone(),
                    title: ticket.title.clone(),
                    body: ticket.prompt.clone(),
                    labels: labels_for(&[], ticket.stage),
                });
            }
            continue;
        };
        let open = remote.open.iter().find(|i| i.number == link.number);
        if ticket.remote {
            mirror(&mut plan, ticket, open);
        } else if !link.closed {
            // `None`: not looked up this time; `Some(None)`: gone.
            let seen = open
                .map(Some)
                .or_else(|| remote.fetched.get(&link.number).map(Option::as_ref));
            own(&mut plan, ticket, link, seen);
        }
    }
    for issue in remote.open.iter().filter(|i| !linked.contains(&i.number)) {
        let mut ticket = Ticket::new(
            project,
            issue.title.clone(),
            issue.body.clone(),
            defaults.clone(),
        );
        ticket.issue = Some(issue.link());
        if !issue.stage().is_unstarted() {
            ticket.remote = true;
        }
        ticket.set_stage(issue.stage());
        plan.imported.push(ticket);
    }
    plan
}

/// A ticket another computer started follows its issue, and leaves the
/// board with it. Back in Backlog or To Do, it is free to start here.
fn mirror(plan: &mut Plan, ticket: &Ticket, open: Option<&Issue>) {
    let Some(issue) = open else {
        plan.removed.push(ticket.id.clone());
        return;
    };
    let mut changed = ticket.clone();
    changed.title = issue.title.clone();
    changed.prompt = issue.body.clone();
    changed.set_stage(issue.stage());
    changed.remote = !changed.stage.is_unstarted();
    changed.issue = Some(issue.link());
    if changed.title != ticket.title
        || changed.prompt != ticket.prompt
        || changed.stage != ticket.stage
        || changed.remote != ticket.remote
        || changed.issue != ticket.issue
    {
        plan.changed.push(changed);
    }
}

/// A ticket of this computer: it owns the stage; title and description
/// follow whichever side changed until it starts, and so does whether it is
/// queued (To Do) or not (Backlog).
fn own(plan: &mut Plan, ticket: &Ticket, link: &IssueLink, seen: Option<Option<&Issue>>) {
    let Some(seen) = seen else {
        // Done tickets aren't looked up: not open with the label is enough.
        if ticket.stage == Stage::Done {
            plan.changed.push(with_link(
                ticket,
                IssueLink {
                    closed: true,
                    ..link.clone()
                },
            ));
        }
        return;
    };
    // A planning start that failed may have left a worktree: such tickets
    // stay to be deleted here, and only stop following their issue.
    let unstarted = ticket.stage.is_unstarted() && ticket.base.is_none();
    let issue = match seen {
        Some(issue) if !issue.closed && issue.labelled() => issue,
        // Closed, unlabelled or gone: unstarted tickets leave with it; started
        // ones carry on without it.
        _ if unstarted => {
            plan.removed.push(ticket.id.clone());
            return;
        }
        Some(issue) => {
            plan.changed.push(with_link(ticket, issue.link()));
            return;
        }
        None => {
            plan.changed.push(with_link(
                ticket,
                IssueLink {
                    closed: true,
                    ..link.clone()
                },
            ));
            return;
        }
    };
    let update = |change: Change| Write::Update {
        ticket: ticket.id.clone(),
        number: issue.number,
        change,
    };
    match ticket.stage {
        Stage::Done => plan.writes.push(update(Change {
            labels: Some(labels_for(&issue.labels, Stage::Done)),
            close: Some(true),
            ..Default::default()
        })),
        // Moved on since last seen, and not by us: another computer started it.
        stage
            if stage.is_unstarted()
                && !issue.stage().is_unstarted()
                && issue.stage() != link.stage
                && !unstarted =>
        {
            plan.changed.push(with_link(
                ticket,
                IssueLink {
                    closed: true,
                    ..issue.link()
                },
            ));
        }
        stage
            if stage.is_unstarted()
                && !issue.stage().is_unstarted()
                && issue.stage() != link.stage =>
        {
            let mut changed = with_link(ticket, issue.link());
            changed.remote = true;
            changed.set_stage(issue.stage());
            changed.title = issue.title.clone();
            changed.prompt = issue.body.clone();
            plan.changed.push(changed);
        }
        stage if stage.is_unstarted() => {
            let mut change = Change::default();
            let mut changed = ticket.clone();
            // Each side's value since last seen: ours wins when both changed.
            if ticket.title != issue.title {
                if ticket.title != link.title {
                    change.title = Some(ticket.title.clone());
                } else {
                    changed.title = issue.title.clone();
                }
            }
            if ticket.prompt != issue.body {
                if ticket.prompt != link.body {
                    change.body = Some(ticket.prompt.clone());
                } else {
                    changed.prompt = issue.body.clone();
                }
            }
            let theirs = issue.stage();
            if theirs != stage {
                if theirs.is_unstarted() && stage == link.stage {
                    // Queued or taken out of the queue elsewhere.
                    changed.set_stage(theirs);
                } else {
                    // Ours changed, or our own claim from a planning start
                    // that failed.
                    change.labels = Some(labels_for(&issue.labels, stage));
                }
            }
            changed.issue = Some(issue.link());
            if changed.title != ticket.title
                || changed.prompt != ticket.prompt
                || changed.stage != ticket.stage
                || changed.issue != ticket.issue
            {
                plan.changed.push(changed);
            }
            if change != Change::default() {
                plan.writes.push(update(change));
            }
        }
        stage if issue.stage() != stage => plan.writes.push(update(Change {
            labels: Some(labels_for(&issue.labels, stage)),
            ..Default::default()
        })),
        _ => {
            if ticket.issue.as_ref() != Some(&issue.link()) {
                plan.changed.push(with_link(ticket, issue.link()));
            }
        }
    }
}

fn with_link(ticket: &Ticket, link: IssueLink) -> Ticket {
    let mut ticket = ticket.clone();
    ticket.issue = Some(link);
    ticket
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> ProjectRecord {
        ProjectRecord::new("P".into(), "/p".into())
    }

    fn issue(number: u64, title: &str, body: &str, stage: Stage) -> Issue {
        Issue {
            number,
            url: format!("https://github.com/o/r/issues/{number}"),
            title: title.into(),
            body: body.into(),
            labels: labels_for(&["bug".into()], stage),
            closed: false,
        }
    }

    fn ticket(project: &ProjectRecord, title: &str, stage: Stage) -> Ticket {
        let mut ticket = Ticket::new(project, title.into(), "body".into(), AgentSetup::default());
        ticket.stage = stage;
        ticket
    }

    /// `ticket` synced with `issue` as it is.
    fn linked(mut ticket: Ticket, issue: &Issue) -> Ticket {
        ticket.issue = Some(issue.link());
        ticket
    }

    fn open(issues: &[&Issue]) -> Remote {
        Remote {
            open: issues.iter().map(|i| (*i).clone()).collect(),
            fetched: HashMap::new(),
        }
    }

    fn run(project: &ProjectRecord, tickets: &[Ticket], remote: &Remote) -> Plan {
        plan(
            project,
            tickets,
            &HashSet::new(),
            remote,
            &AgentSetup::default(),
        )
    }

    fn update(plan: &Plan) -> &Change {
        match plan.writes.as_slice() {
            [Write::Update { change, .. }] => change,
            writes => panic!("expected one update, got {writes:?}"),
        }
    }

    #[test]
    fn nothing_changes_when_both_sides_agree() {
        let p = project();
        let todo = issue(1, "A", "body", Stage::Todo);
        let started = issue(2, "B", "body", Stage::InProgress);
        let tickets = [
            linked(ticket(&p, "A", Stage::Todo), &todo),
            linked(ticket(&p, "B", Stage::InProgress), &started),
        ];
        let plan = run(&p, &tickets, &open(&[&todo, &started]));
        assert!(plan.changed.is_empty() && plan.imported.is_empty());
        assert!(plan.removed.is_empty() && plan.writes.is_empty());
    }

    #[test]
    fn unlinked_tickets_get_issues_except_done_ones() {
        let p = project();
        let tickets = [
            ticket(&p, "New", Stage::Todo),
            ticket(&p, "Busy", Stage::Planning),
            ticket(&p, "Old", Stage::Done),
        ];
        let plan = run(&p, &tickets, &Remote::default());
        let created: Vec<_> = plan
            .writes
            .iter()
            .map(|w| match w {
                Write::Create { title, labels, .. } => (title.as_str(), labels.clone()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            created,
            [
                ("New", vec!["girard".to_string(), "girard:todo".into()]),
                ("Busy", vec!["girard".to_string(), "girard:planning".into()]),
            ]
        );
    }

    #[test]
    fn new_issues_are_imported_as_to_do_or_mirrors() {
        let p = project();
        let todo = issue(1, "Idea", "Do it", Stage::Todo);
        let started = issue(2, "Elsewhere", "", Stage::Merge);
        let plan = run(&p, &[], &open(&[&todo, &started]));
        let [idea, elsewhere] = plan.imported.as_slice() else {
            panic!("{:?}", plan.imported);
        };
        assert_eq!(
            (idea.title.as_str(), idea.prompt.as_str()),
            ("Idea", "Do it")
        );
        assert!(!idea.remote && idea.stage == Stage::Todo);
        assert_eq!(idea.issue.as_ref().unwrap().number, 1);
        assert!(elsewhere.remote && elsewhere.stage == Stage::Merge);
        assert_eq!(idea.project_id, p.id);
    }

    #[test]
    fn mirrors_follow_their_issue_and_leave_with_it() {
        let p = project();
        let seen = issue(1, "A", "body", Stage::Planning);
        let mut mirror = linked(ticket(&p, "A", Stage::Planning), &seen);
        mirror.remote = true;

        let moved = issue(1, "A2", "new", Stage::InProgress);
        let plan = run(&p, std::slice::from_ref(&mirror), &open(&[&moved]));
        let changed = &plan.changed[0];
        assert_eq!(
            (changed.title.as_str(), changed.prompt.as_str()),
            ("A2", "new")
        );
        assert!(changed.remote && changed.stage == Stage::InProgress);
        assert!(plan.writes.is_empty());

        let released = issue(1, "A", "body", Stage::Todo);
        let plan = run(&p, std::slice::from_ref(&mirror), &open(&[&released]));
        assert!(!plan.changed[0].remote && plan.changed[0].stage == Stage::Todo);

        let plan = run(&p, std::slice::from_ref(&mirror), &Remote::default());
        assert_eq!(plan.removed, [mirror.id]);
    }

    #[test]
    fn to_do_edits_flow_from_the_side_that_changed() {
        let p = project();
        let seen = issue(1, "Title", "body", Stage::Todo);
        let base = linked(ticket(&p, "Title", Stage::Todo), &seen);

        // Edited on GitHub: pulled.
        let edited = issue(1, "Renamed", "longer body", Stage::Todo);
        let plan = run(&p, std::slice::from_ref(&base), &open(&[&edited]));
        assert_eq!(plan.changed[0].title, "Renamed");
        assert_eq!(plan.changed[0].prompt, "longer body");
        assert_eq!(plan.changed[0].issue, Some(edited.link()));
        assert!(plan.writes.is_empty());

        // Edited here: pushed, even when GitHub changed the same field.
        let mut local = base.clone();
        local.title = "Mine".into();
        let plan = run(&p, std::slice::from_ref(&local), &open(&[&seen]));
        assert_eq!(update(&plan).title.as_deref(), Some("Mine"));
        assert_eq!(update(&plan).body, None);
        let plan = run(&p, &[local], &open(&[&edited]));
        assert_eq!(update(&plan).title.as_deref(), Some("Mine"));
        // The description changed only there, so it comes here.
        assert_eq!(plan.changed[0].prompt, "longer body");
        assert_eq!(plan.changed[0].title, "Mine");
    }

    #[test]
    fn a_to_do_ticket_started_elsewhere_becomes_a_mirror() {
        let p = project();
        let seen = issue(1, "T", "body", Stage::Todo);
        let base = linked(ticket(&p, "T", Stage::Todo), &seen);
        let claimed = issue(1, "T", "body", Stage::Planning);
        let plan = run(&p, &[base], &open(&[&claimed]));
        assert!(plan.changed[0].remote && plan.changed[0].stage == Stage::Planning);
        assert!(plan.writes.is_empty());
    }

    #[test]
    fn queueing_follows_the_side_that_changed() {
        let p = project();
        let seen = issue(1, "T", "body", Stage::Backlog);
        let base = linked(ticket(&p, "T", Stage::Backlog), &seen);
        // Queued on another computer: followed here.
        let queued = issue(1, "T", "body", Stage::Todo);
        let plan = run(&p, std::slice::from_ref(&base), &open(&[&queued]));
        assert!(!plan.changed[0].remote && plan.changed[0].stage == Stage::Todo);
        assert!(plan.writes.is_empty());
        // Queued here: written, even when the other side changed too.
        let mut mine = base.clone();
        mine.stage = Stage::Todo;
        let plan = run(&p, std::slice::from_ref(&mine), &open(&[&seen]));
        assert!(plan.changed.is_empty());
        assert_eq!(
            update(&plan).labels,
            Some(vec![
                "bug".to_string(),
                "girard".into(),
                "girard:todo".into()
            ])
        );
        let mut unqueued = linked(ticket(&p, "T", Stage::Todo), &queued);
        unqueued.stage = Stage::Backlog;
        let plan = run(&p, &[unqueued], &open(&[&queued]));
        assert!(plan.changed.is_empty());
        assert!(
            update(&plan)
                .labels
                .as_ref()
                .is_some_and(|l| l.contains(&"girard:backlog".to_string()))
        );
    }

    #[test]
    fn our_own_failed_claim_is_taken_back() {
        let p = project();
        let claimed = issue(1, "T", "body", Stage::Planning);
        let ticket = linked(ticket(&p, "T", Stage::Todo), &claimed);
        let plan = run(&p, &[ticket], &open(&[&claimed]));
        assert!(plan.changed.iter().all(|t| !t.remote));
        assert_eq!(
            update(&plan).labels,
            Some(vec![
                "bug".to_string(),
                "girard".into(),
                "girard:todo".into()
            ])
        );
    }

    #[test]
    fn to_do_tickets_leave_with_closed_unlabelled_or_deleted_issues() {
        let p = project();
        let seen = issue(1, "T", "body", Stage::Todo);
        let base = linked(ticket(&p, "T", Stage::Todo), &seen);
        let mut closed = seen.clone();
        closed.closed = true;
        let mut unlabelled = seen.clone();
        unlabelled.labels = vec!["bug".into()];
        for fetched in [Some(closed), Some(unlabelled), None] {
            let remote = Remote {
                open: vec![],
                fetched: HashMap::from([(1, fetched)]),
            };
            assert_eq!(
                run(&p, std::slice::from_ref(&base), &remote).removed,
                std::slice::from_ref(&base.id)
            );
        }
        // Not looked up yet: left alone.
        assert!(
            run(&p, std::slice::from_ref(&base), &Remote::default())
                .removed
                .is_empty()
        );

        // A failed planning start may have left a worktree: kept, detached.
        let mut tried = base;
        tried.base = Some("abc".into());
        let remote = Remote {
            open: vec![],
            fetched: HashMap::from([(1, None)]),
        };
        let plan = run(&p, std::slice::from_ref(&tried), &remote);
        assert!(plan.removed.is_empty());
        assert!(plan.changed[0].issue.as_ref().unwrap().closed);
        let claimed = issue(1, "T", "body", Stage::Planning);
        let plan = run(&p, &[tried], &open(&[&claimed]));
        assert!(!plan.changed[0].remote && plan.changed[0].issue.as_ref().unwrap().closed);
    }

    #[test]
    fn started_tickets_push_their_stage_and_never_reopen() {
        let p = project();
        let seen = issue(1, "T", "body", Stage::Planning);
        let base = linked(ticket(&p, "T", Stage::InProgress), &seen);
        let plan = run(&p, std::slice::from_ref(&base), &open(&[&seen]));
        assert_eq!(
            update(&plan).labels,
            Some(vec![
                "bug".to_string(),
                "girard".into(),
                "girard:in-progress".into()
            ])
        );

        let mut closed = seen.clone();
        closed.closed = true;
        for fetched in [Some(closed), None] {
            let remote = Remote {
                open: vec![],
                fetched: HashMap::from([(1, fetched)]),
            };
            let plan = run(&p, std::slice::from_ref(&base), &remote);
            assert!(plan.writes.is_empty() && plan.removed.is_empty());
            assert!(plan.changed[0].issue.as_ref().unwrap().closed);
            assert_eq!(plan.changed[0].stage, Stage::InProgress);
        }
        // Detached tickets are no longer followed.
        let mut detached = base.clone();
        detached.issue.as_mut().unwrap().closed = true;
        assert!(watched(&p.id, std::slice::from_ref(&detached)).is_empty());
        let plan = run(&p, &[detached], &open(&[&seen]));
        assert!(plan.writes.is_empty() && plan.changed.is_empty() && plan.imported.is_empty());
    }

    #[test]
    fn done_tickets_close_their_issue_once() {
        let p = project();
        let seen = issue(1, "T", "body", Stage::Merge);
        let done = linked(ticket(&p, "T", Stage::Done), &seen);
        let plan = run(&p, std::slice::from_ref(&done), &open(&[&seen]));
        assert_eq!(update(&plan).close, Some(true));
        assert_eq!(
            update(&plan).labels,
            Some(vec!["bug".to_string(), "girard".into()])
        );
        // Not open any more: recorded as closed, nothing written.
        let plan = run(&p, &[done], &Remote::default());
        assert!(plan.writes.is_empty());
        assert!(plan.changed[0].issue.as_ref().unwrap().closed);
    }

    #[test]
    fn busy_deleting_and_other_projects_tickets_are_left_alone() {
        let p = project();
        let other = project();
        let seen = issue(1, "T", "body", Stage::Todo);
        let edited = issue(1, "Renamed", "body", Stage::Todo);
        let busy = linked(ticket(&p, "T", Stage::Todo), &seen);
        let mut deleting = ticket(&p, "D", Stage::Todo);
        deleting.deletion_pending = true;
        let elsewhere = ticket(&other, "O", Stage::Todo);
        let plan = plan(
            &p,
            &[busy.clone(), deleting, elsewhere],
            &HashSet::from([busy.id.clone()]),
            &open(&[&edited]),
            &AgentSetup::default(),
        );
        assert!(plan.changed.is_empty() && plan.writes.is_empty());
        // Its issue is still linked, so it isn't imported again.
        assert!(plan.imported.is_empty() && plan.removed.is_empty());
    }
}
