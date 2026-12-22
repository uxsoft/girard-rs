//! What the sidebar lists: projects with their sessions, automations and
//! the summaries the rail and the tree show.

use super::*;

/// What the sidebar shows for an automation.
#[derive(Clone)]
pub(super) struct AutomationRow {
    pub(in crate::workspace) id: String,
    pub(in crate::workspace) project_id: Option<String>,
    pub(in crate::workspace) session: Option<Entity<Session>>,
    pub(in crate::workspace) name: String,
    pub(in crate::workspace) active: bool,
    pub(in crate::workspace) status: Status,
    /// When it runs next; `None` while paused.
    pub(in crate::workspace) next_run: Option<chrono::DateTime<chrono::Utc>>,
    pub(in crate::workspace) last_run: Option<chrono::DateTime<chrono::Utc>>,
    /// Whether it is switched on, as opposed to just having no next run.
    pub(in crate::workspace) enabled: bool,
    pub(in crate::workspace) flagged: bool,
    /// Its last run finished unseen.
    pub(in crate::workspace) unseen: bool,
}

impl AutomationRow {
    pub(super) fn tooltip(&self) -> String {
        match self.next_run {
            Some(at) => format!(
                "{} · Next run {}",
                self.name,
                crate::wakeups::format_local(at)
            ),
            None => format!("{} · Paused", self.name),
        }
    }
}

/// The automations the panel lists, each group in its own order.
#[derive(Default)]
pub(super) struct AutomationGroups {
    pub(in crate::workspace) needs_you: Vec<AutomationRow>,
    pub(in crate::workspace) running: Vec<AutomationRow>,
    pub(in crate::workspace) scheduled: Vec<AutomationRow>,
    pub(in crate::workspace) paused: Vec<AutomationRow>,
}

impl AutomationGroups {
    /// Every row, in the order the panel lists them.
    pub(super) fn into_rows(self) -> impl Iterator<Item = AutomationRow> {
        self.needs_you
            .into_iter()
            .chain(self.running)
            .chain(self.scheduled)
            .chain(self.paused)
    }
}

/// A project's sessions as its panel lists them; those of a group by most
/// recently updated. Idle Done tickets aren't listed at all.
#[derive(Default)]
pub(super) struct ProjectGroups {
    pub(in crate::workspace) orchestrator: Option<Entity<Session>>,
    pub(in crate::workspace) needs_you: Vec<ProjectRow>,
    pub(in crate::workspace) working: Vec<ProjectRow>,
    /// Idle ones whose last turn finished unseen.
    pub(in crate::workspace) finished: Vec<ProjectRow>,
    pub(in crate::workspace) idle: Vec<ProjectRow>,
}

/// A session the panel lists, with the code review of its ticket nested
/// under it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProjectRow<S = Entity<Session>> {
    pub(super) session: S,
    pub(super) reviewer: Option<S>,
}

/// A row as the panel draws it: `nested` under the row above when it is
/// that ticket's code review.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ListedRow<S = Entity<Session>> {
    pub(super) session: S,
    pub(super) nested: bool,
}

impl<S: Clone> ProjectRow<S> {
    pub(super) fn plain(session: S) -> Self {
        Self {
            session,
            reviewer: None,
        }
    }

    /// Its session, then its code review nested under it.
    pub(super) fn listed(&self) -> impl Iterator<Item = ListedRow<S>> + '_ {
        let session = ListedRow {
            session: self.session.clone(),
            nested: false,
        };
        let reviewer = self.reviewer.iter().map(|r| ListedRow {
            session: r.clone(),
            nested: true,
        });
        std::iter::once(session).chain(reviewer)
    }

    /// What a search lists of it: a hit brings its code review along,
    /// nested; a review that matches alone is listed on its own.
    pub(super) fn search(&self, hit: impl Fn(&S) -> bool) -> Vec<ListedRow<S>> {
        if hit(&self.session) {
            return self.listed().collect();
        }
        self.reviewer
            .iter()
            .filter(|r| hit(r))
            .map(|r| ListedRow {
                session: r.clone(),
                nested: false,
            })
            .collect()
    }
}

/// Every row of `rows`, in order, code reviews under their tickets.
pub(super) fn listed<S: Clone>(rows: &[ProjectRow<S>]) -> impl Iterator<Item = ListedRow<S>> + '_ {
    rows.iter().flat_map(ProjectRow::listed)
}

/// Where the tree draws a session's row: in the Needs you list on top, or
/// below it, under a project, among the automations or in a search. What
/// waits for you is drawn in both while its project is unfolded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::workspace) enum RowPlace {
    Top,
    Below,
}

/// A row of the Needs you list at the top of the tree.
pub(super) enum Waiting {
    /// A session of the project, by id, with its code review nested.
    Project(String, ProjectRow),
    Automation(AutomationRow),
    SkillsSync(Entity<Session>),
}

/// What the tree lists without a search, gathered once for a draw.
pub(super) struct Tree {
    /// Every project's id, by name, with its sessions grouped.
    pub(in crate::workspace) projects: Vec<(String, ProjectGroups)>,
    pub(in crate::workspace) automations: AutomationGroups,
    pub(in crate::workspace) skills_sync: Option<Entity<Session>>,
}

impl Tree {
    /// What waits for you across every project and automation, newest
    /// first, as the top of the tree lists it.
    pub(super) fn needs_you(&self, cx: &App) -> Vec<Waiting> {
        let mut rows: Vec<(Option<chrono::DateTime<chrono::Utc>>, Waiting)> = Vec::new();
        for (project, groups) in &self.projects {
            let orchestrator = groups
                .orchestrator
                .clone()
                .filter(|o| listed_on_top(o, cx))
                .map(ProjectRow::plain);
            for row in orchestrator
                .into_iter()
                .chain(groups.needs_you.iter().cloned())
            {
                let at = row.session.read(cx).record.updated_at;
                rows.push((Some(at), Waiting::Project(project.clone(), row)));
            }
        }
        for row in &self.automations.needs_you {
            let at = row.session.as_ref().map(|s| s.read(cx).record.updated_at);
            rows.push((at.or(row.last_run), Waiting::Automation(row.clone())));
        }
        if let Some(session) = self
            .skills_sync
            .clone()
            .filter(|s| urgency(s.read(cx).status()) == 2)
        {
            let at = session.read(cx).record.updated_at;
            rows.push((Some(at), Waiting::SkillsSync(session)));
        }
        rows.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        rows.into_iter().map(|(_, row)| row).collect()
    }
}

/// The rows an unfolded project lists under its own: all of its sessions,
/// what waits for you included, though the top of the tree lists that too.
pub(super) fn tree_rows(groups: &ProjectGroups) -> Vec<ListedRow> {
    let orchestrator = groups.orchestrator.clone().map(|session| ListedRow {
        session,
        nested: false,
    });
    orchestrator
        .into_iter()
        .chain(listed(&groups.needs_you))
        .chain(listed(&groups.working))
        .chain(listed(&groups.finished))
        .chain(listed(&groups.idle))
        .collect()
}

/// What a project's sessions add up to, a ticket and its code review once by
/// the more urgent of the two; its automations are listed apart, so they
/// count apart.
pub(super) fn sessions_summary(groups: &ProjectGroups, cx: &App) -> Summary {
    let status = |row: &ProjectRow| {
        let reviewer = row.reviewer.as_ref().map(|r| r.read(cx).status());
        row_status(row.session.read(cx).status(), reviewer)
    };
    let orchestrator = groups
        .orchestrator
        .iter()
        .filter(|o| finished_unseen(o.read(cx)))
        .count();
    let summary = summarize(
        groups
            .orchestrator
            .iter()
            .map(|o| o.read(cx).status())
            .chain(
                groups
                    .needs_you
                    .iter()
                    .chain(&groups.working)
                    .chain(&groups.idle)
                    .map(status),
            ),
    );
    Summary {
        finished: groups.finished.len() + orchestrator,
        ..summary
    }
}

/// Whether `session`'s row says it finished out of view.
pub(in crate::workspace) fn finished_unseen(session: &Session) -> bool {
    session.record.unseen
        && session.status() == Status::Idle
        && session.record.ticket != Some(crate::session::TicketPhase::Done)
}

/// The groups of a project's sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Group {
    NeedsYou,
    Working,
    Finished,
    Idle,
    Done,
}

/// Whether a project's orchestrator goes in the Needs you list: it waits
/// for you, or it is using your computer.
pub(super) fn listed_on_top(session: &Entity<Session>, cx: &App) -> bool {
    let s = session.read(cx);
    urgency(s.status()) == 2 || crate::computer_use::indicator::is_using(s.id(), cx)
}

/// How much a status asks of you.
pub(super) fn urgency(status: Status) -> u8 {
    match status {
        Status::NeedsInput | Status::Error => 2,
        Status::Working => 1,
        Status::Idle => 0,
    }
}

/// The more urgent of a session's own and its code review's status, which
/// its row shows and the rail counts.
pub(super) fn row_status(own: Status, reviewer: Option<Status>) -> Status {
    reviewer
        .filter(|r| urgency(*r) > urgency(own))
        .unwrap_or(own)
}

/// Where a session goes, by the more urgent of its own and its code
/// review's status; a Done ticket is only left out while both are idle.
pub(super) fn group_of(own: Status, reviewer: Option<Status>, done: bool, unseen: bool) -> Group {
    match row_status(own, reviewer) {
        Status::NeedsInput | Status::Error => Group::NeedsYou,
        Status::Working => Group::Working,
        Status::Idle if done => Group::Done,
        Status::Idle if unseen => Group::Finished,
        Status::Idle => Group::Idle,
    }
}

/// What a rail tile says about the sessions behind it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::workspace) struct Summary {
    /// The most urgent status.
    pub(in crate::workspace) status: Status,
    /// How many wait for you.
    pub(in crate::workspace) waiting: usize,
    pub(in crate::workspace) working: usize,
    pub(in crate::workspace) failed: usize,
    /// How many finished out of view.
    pub(in crate::workspace) finished: usize,
}

impl Summary {
    /// `name`, with what its sessions are up to.
    pub(super) fn tooltip(&self, name: &str) -> String {
        let parts: Vec<String> = [
            (self.waiting, "Review"),
            (self.working, "working"),
            (self.failed, "failed"),
            (self.finished, "finished"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, what)| format!("{count} {what}"))
        .collect();
        match parts.is_empty() {
            true => name.to_string(),
            false => format!("{name}: {}", parts.join(", ")),
        }
    }
}

/// What `statuses` add up to.
pub(super) fn summarize(statuses: impl IntoIterator<Item = Status>) -> Summary {
    let statuses: Vec<Status> = statuses.into_iter().collect();
    let count = |status| statuses.iter().filter(|s| **s == status).count();
    Summary {
        status: [Status::NeedsInput, Status::Error, Status::Working]
            .into_iter()
            .find(|s| statuses.contains(s))
            .unwrap_or(Status::Idle),
        waiting: count(Status::NeedsInput),
        working: count(Status::Working),
        failed: count(Status::Error),
        finished: 0,
    }
}

/// Where `query`, which is lower case, first occurs in `title`, ignoring case.
pub(super) fn title_match(title: &str, query: &str) -> Option<std::ops::Range<usize>> {
    if query.is_empty() {
        return None;
    }
    title.char_indices().find_map(|(start, _)| {
        let mut wanted = query.chars();
        let mut end = start;
        for c in title[start..].chars() {
            for lower in c.to_lowercase() {
                if wanted.next() != Some(lower) {
                    return None;
                }
            }
            end += c.len_utf8();
            if wanted.as_str().is_empty() {
                return Some(start..end);
            }
        }
        None
    })
}

impl Workspace {
    /// What the sessions of a project add up to: its rows as the panel
    /// lists them, a ticket and its code review counting once by the more
    /// urgent of the two, and its automations.
    pub(in crate::workspace) fn project_summary(&self, project_id: &str, cx: &App) -> Summary {
        let rows = self.project_rows(project_id, cx);
        let automations: Vec<_> = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| {
                s.record.project_id.as_deref() == Some(project_id)
                    && s.record.automation_id().is_some()
            })
            .collect();
        let finished = rows
            .iter()
            .map(|row| row.session.read(cx))
            .chain(automations.iter().copied())
            .filter(|s| finished_unseen(s))
            .count();
        let summary = summarize(
            rows.iter()
                .map(|row| {
                    let reviewer = row.reviewer.as_ref().map(|r| r.read(cx).status());
                    row_status(row.session.read(cx).status(), reviewer)
                })
                .chain(automations.iter().map(|s| s.status())),
        );
        Summary {
            finished,
            ..summary
        }
    }

    /// What every automation and the skills sync chat add up to.
    pub(in crate::workspace) fn automations_summary(&self, cx: &App) -> Summary {
        let runs: Vec<_> = self
            .sessions
            .iter()
            .map(|s| s.read(cx))
            .filter(|s| s.record.automation_id().is_some() || s.record.is_skills_sync())
            .collect();
        Summary {
            finished: runs.iter().filter(|s| finished_unseen(s)).count(),
            ..summarize(runs.iter().map(|s| s.status()))
        }
    }

    /// `title`, with what the search found in it marked.
    pub(super) fn titled(&self, title: String, theme: &Theme, cx: &App) -> AnyElement {
        match title_match(&title, &self.sidebar_query(cx)) {
            Some(found) => StyledText::new(title)
                .with_highlights(vec![(
                    found,
                    HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        background_color: Some(theme.sidebar_accent),
                        ..Default::default()
                    },
                )])
                .into_any_element(),
            None => title.into_any_element(),
        }
    }

    /// The projects, by name.
    pub(in crate::workspace) fn sorted_projects(&self) -> Vec<&ProjectRecord> {
        let mut projects: Vec<&ProjectRecord> = self.projects.iter().collect();
        projects.sort_by_cached_key(|p| p.name.to_lowercase());
        projects
    }

    /// What a search finds in each project that has a hit, by project name.
    pub(super) fn sidebar_search_results(
        &self,
        query: &str,
        cx: &App,
    ) -> Vec<(String, Vec<ListedRow>)> {
        self.sorted_projects()
            .into_iter()
            .filter_map(|project| {
                let groups = self.project_groups(&project.id, cx);
                let hit =
                    |s: &Entity<Session>| title_match(&s.read(cx).record.title, query).is_some();
                let found: Vec<_> = groups
                    .orchestrator
                    .map(ProjectRow::plain)
                    .into_iter()
                    .chain(groups.needs_you)
                    .chain(groups.working)
                    .chain(groups.finished)
                    .chain(groups.idle)
                    .flat_map(|row| row.search(hit))
                    .collect();
                (!found.is_empty()).then(|| (project.name.clone(), found))
            })
            .collect()
    }

    /// The skills sync chat, while a search doesn't leave it out.
    pub(super) fn listed_skills_sync(&self, cx: &App) -> Option<Entity<Session>> {
        let query = self.sidebar_query(cx);
        self.skills_sync_session(cx)
            .filter(|_| query.is_empty() || title_match("Skills sync", &query).is_some())
    }

    /// What the tree lists without a search, gathered once for a draw.
    pub(super) fn tree(&self, cx: &App) -> Tree {
        Tree {
            projects: self
                .sorted_projects()
                .into_iter()
                .map(|p| (p.id.clone(), self.project_groups(&p.id, cx)))
                .collect(),
            automations: self.automation_groups(None, cx),
            skills_sync: self.skills_sync_session(cx),
        }
    }

    pub(super) fn automation_rows(&self, cx: &App) -> Vec<AutomationRow> {
        let mut rows: Vec<AutomationRow> = self
            .automations
            .read(cx)
            .all()
            .iter()
            .map(|a| {
                let session = self.session_by_id(&a.session_id, cx);
                AutomationRow {
                    id: a.id.clone(),
                    project_id: a.project_id.clone(),
                    name: a.name.clone(),
                    active: session
                        .as_ref()
                        .is_some_and(|s| self.active.as_ref() == Some(s)),
                    status: session
                        .as_ref()
                        .map(|s| s.read(cx).status())
                        .unwrap_or(Status::Idle),
                    next_run: a.next_run_at.filter(|_| a.enabled),
                    last_run: a.last_run_at,
                    enabled: a.enabled,
                    flagged: session
                        .as_ref()
                        .is_some_and(|s| self.session_flagged(s.read(cx))),
                    unseen: session
                        .as_ref()
                        .is_some_and(|s| finished_unseen(s.read(cx))),
                    session,
                }
            })
            .collect();
        rows.sort_by_cached_key(|r| r.name.to_lowercase());
        rows
    }

    /// The automations of `project`, or all of them, grouped as the panel
    /// lists them: what's scheduled soonest first, the rest by name.
    pub(super) fn automation_groups(&self, project: Option<&str>, cx: &App) -> AutomationGroups {
        let mut groups = AutomationGroups::default();
        let query = match project {
            Some(_) => String::new(),
            None => self.sidebar_query(cx),
        };
        for row in self.automation_rows(cx) {
            if project.is_some() && row.project_id.as_deref() != project {
                continue;
            }
            if !query.is_empty() && title_match(&row.name, &query).is_none() {
                continue;
            }
            match (row.status, row.next_run) {
                (Status::NeedsInput | Status::Error, _) => groups.needs_you.push(row),
                (Status::Working, _) => groups.running.push(row),
                (Status::Idle, Some(_)) => groups.scheduled.push(row),
                (Status::Idle, None) => groups.paused.push(row),
            }
        }
        groups.scheduled.sort_by_key(|row| row.next_run);
        groups
    }

    /// A project's rows, newest first: its sessions but automations, each
    /// ticket's with its code review nested, and a review whose ticket's
    /// session isn't listed on its own. One pass over the sessions and the
    /// project's tickets.
    pub(super) fn project_rows(&self, project_id: &str, cx: &App) -> Vec<ProjectRow> {
        let mut sessions = Vec::new();
        let mut reviewers = Vec::new();
        for session in &self.sessions {
            let r = &session.read(cx).record;
            if r.project_id.as_deref() != Some(project_id) || r.automation_id().is_some() {
                continue;
            }
            match r.review_of() {
                Some(_) => reviewers.push(session.clone()),
                None => sessions.push(session.clone()),
            }
        }
        let mut nested: HashMap<EntityId, Entity<Session>> = HashMap::new();
        let mut rows = Vec::new();
        if !reviewers.is_empty() {
            // Each review's ticket session, by the reviewer's id.
            let ticket_of: HashMap<&str, &str> = self
                .workflow
                .tickets
                .iter()
                .filter(|t| t.project_id == project_id)
                .filter_map(|t| {
                    Some((
                        t.review.as_ref()?.session_id.as_str(),
                        t.session_id.as_str(),
                    ))
                })
                .collect();
            let listed: HashMap<&str, EntityId> = sessions
                .iter()
                .map(|s| (s.read(cx).id(), s.entity_id()))
                .collect();
            for reviewer in reviewers {
                let ticket = ticket_of
                    .get(reviewer.read(cx).id())
                    .and_then(|id| listed.get(id))
                    .copied();
                match ticket {
                    Some(t) if !nested.contains_key(&t) => {
                        nested.insert(t, reviewer);
                    }
                    _ => rows.push(ProjectRow::plain(reviewer)),
                }
            }
        }
        rows.extend(sessions.into_iter().map(|session| ProjectRow {
            reviewer: nested.remove(&session.entity_id()),
            session,
        }));
        rows.sort_by_key(|row| std::cmp::Reverse(row.session.read(cx).record.updated_at));
        rows
    }

    /// A project's sessions, grouped as its panel lists them. Idle Done
    /// tickets are left out, so the list doesn't grow with history; the
    /// board and the palette still open them.
    pub(super) fn project_groups(&self, project_id: &str, cx: &App) -> ProjectGroups {
        let mut groups = ProjectGroups::default();
        for row in self.project_rows(project_id, cx) {
            let s = row.session.read(cx);
            if s.record.is_orchestrator() && groups.orchestrator.is_none() {
                groups.orchestrator = Some(row.session);
                continue;
            }
            // A Done ticket is only left out while nothing's happening in it,
            // so the list and the rail's badges tell the same story. A review
            // listed on its own goes with its ticket; one whose ticket is gone
            // stays listed, so it can still be deleted.
            let done = match s.record.review_of() {
                Some(_) => self
                    .review_ticket(&s.record)
                    .is_some_and(|t| t.stage == crate::kanban::Stage::Done),
                None => s.record.ticket == Some(crate::session::TicketPhase::Done),
            };
            let reviewer = row.reviewer.as_ref().map(|r| r.read(cx).status());
            // A session using the computer stays in sight, on top.
            if crate::computer_use::indicator::is_using(s.id(), cx) {
                groups.needs_you.push(row);
                continue;
            }
            match group_of(s.status(), reviewer, done, s.record.unseen) {
                Group::NeedsYou => groups.needs_you.push(row),
                Group::Working => groups.working.push(row),
                Group::Finished => groups.finished.push(row),
                Group::Idle => groups.idle.push(row),
                Group::Done => {}
            }
        }
        groups
    }

    /// Every row of a session the tree draws, top to bottom, with where it
    /// is: what waits for you is drawn on top and again under its unfolded
    /// project. Keyboard navigation steps through these rows.
    pub(in crate::workspace) fn sidebar_rows(&self, cx: &App) -> Vec<(Entity<Session>, RowPlace)> {
        let below = |session| (session, RowPlace::Below);
        let query = self.sidebar_query(cx);
        if !query.is_empty() {
            let mut rows: Vec<_> = self
                .sidebar_search_results(&query, cx)
                .into_iter()
                .flat_map(|(_, rows)| rows)
                .map(|row| below(row.session))
                .collect();
            rows.extend(
                self.automation_groups(None, cx)
                    .into_rows()
                    .filter_map(|row| row.session)
                    .map(below),
            );
            rows.extend(self.listed_skills_sync(cx).map(below));
            return rows;
        }
        let tree = self.tree(cx);
        let mut rows = Vec::new();
        let mut skills_sync_waits = false;
        for row in tree.needs_you(cx) {
            let top = |session| (session, RowPlace::Top);
            match row {
                Waiting::Project(_, row) => rows.extend(row.listed().map(|row| top(row.session))),
                Waiting::Automation(row) => rows.extend(row.session.map(top)),
                Waiting::SkillsSync(session) => {
                    skills_sync_waits = true;
                    rows.push(top(session));
                }
            }
        }
        for (project, groups) in &tree.projects {
            if self.project_unfolded(project) {
                rows.extend(tree_rows(groups).into_iter().map(|row| below(row.session)));
            }
        }
        let unfolded = self.settings.ui.automations_unfolded;
        let Tree {
            automations,
            skills_sync,
            ..
        } = tree;
        rows.extend(
            automations
                .running
                .into_iter()
                .chain(automations.scheduled)
                .chain(automations.paused)
                .filter(|row| unfolded || row.active || row.unseen)
                .filter_map(|row| row.session)
                .map(below),
        );
        if !skills_sync_waits {
            rows.extend(
                skills_sync
                    .filter(|s| unfolded || self.active.as_ref() == Some(s))
                    .map(below),
            );
        }
        rows
    }

    /// Every session the tree lists, top to bottom, once each, where it's
    /// drawn first.
    #[cfg(test)]
    pub(in crate::workspace) fn sidebar_sessions(&self, cx: &App) -> Vec<Entity<Session>> {
        let mut seen = HashSet::new();
        self.sidebar_rows(cx)
            .into_iter()
            .map(|(session, _)| session)
            .filter(|s| seen.insert(s.entity_id()))
            .collect()
    }

    /// Where `session` was last chosen in the tree: on top unless its row
    /// below was.
    pub(super) fn picked_place(&self, session: &Entity<Session>) -> RowPlace {
        match self.sidebar_below_pick.as_ref() == Some(session) {
            true => RowPlace::Below,
            false => RowPlace::Top,
        }
    }

    /// Opens `session` from its row at `place` in the tree.
    pub(super) fn activate_row(
        &mut self,
        session: Entity<Session>,
        place: RowPlace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate(session.clone(), window, cx);
        self.sidebar_below_pick = (place == RowPlace::Below).then_some(session);
    }

    /// What waits for you, as the top of the sidebar lists it.
    pub(in crate::workspace) fn needing_you(&self, cx: &App) -> Vec<Entity<Session>> {
        self.tree(cx)
            .needs_you(cx)
            .into_iter()
            .filter_map(|row| match row {
                Waiting::Project(_, row) => Some(row.session),
                Waiting::Automation(row) => row.session,
                Waiting::SkillsSync(session) => Some(session),
            })
            .collect()
    }
}

#[cfg(test)]
impl Workspace {
    /// What `project_id`'s row in the tree says about its sessions.
    pub(in crate::workspace) fn tree_row_summary(&self, project_id: &str, cx: &App) -> Summary {
        sessions_summary(&self.project_groups(project_id, cx), cx)
    }
}
