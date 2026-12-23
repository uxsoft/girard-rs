//! What the command palette offers and how a query ranks it: a fuzzy match
//! over titles and details, recent targets first.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::canvas::CanvasTool;
use crate::canvas::diff::FileStatus;
use crate::session::Status;

/// How many targets the palette remembers.
pub(crate) const RECENT_LIMIT: usize = 20;
/// How many of them lead the palette before anything is typed.
const RECENT_SHOWN: usize = 8;
/// How many matches a query lists.
const RESULTS_LIMIT: usize = 50;
/// How many entries of each kind are listed before anything is typed; the
/// rest are a query away. The palette lays out every row it lists.
const SECTION_LIMIT: usize = 25;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaletteAction {
    OpenSettings,
    NewTicket {
        project: String,
    },
    NewAutomation,
    RunAutomation {
        id: String,
    },
    OpenCanvasTool(CanvasTool),
    OpenKanban,
    MoveTicketToNextStage,
    ToggleCodeReview,
    ToggleSidebar,
    ToggleCanvas,
    FindInConversation,
    FocusComposer,
    AddProjectFromFolder,
    CloneFromGitHub,
    NewProject,
    /// Arms sleeping or shutting down once every agent is done.
    PowerWhenDone(crate::power::PowerAction),
    /// Disarms it.
    CancelPowerWhenDone,
    /// A side chat with no project.
    NewChat,
    /// A side chat with no project, asking `text`.
    AskChat {
        text: String,
    },
    /// A side chat about a session (`/btw`), asking `text`.
    AskAboutSession {
        session_id: String,
        text: String,
    },
    /// One of this run's side chats, again.
    OpenSideChat {
        id: u64,
    },
}

/// Where a palette entry goes, or what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Session(String),
    Ticket(String),
    Project(String),
    Home,
    /// Every project's board in one.
    AllBoards,
    /// The sidebar's Automations panel, which the palette lists with the
    /// projects since the rail does.
    Automations,
    Action(PaletteAction),
    /// A file of the conversation's folder, by its path below it.
    File(String),
}

/// The palette's sections, in the order they are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Kind {
    /// This run's side chats.
    Chat,
    Action,
    Session,
    Ticket,
    Project,
    File,
}

impl Kind {
    /// What follows the projects and the recent targets.
    const REST: [Self; 4] = [Self::Chat, Self::Action, Self::Session, Self::Ticket];

    fn heading(self) -> &'static str {
        match self {
            Self::Chat => "Open chats",
            Self::Action => "Actions",
            Self::Session => "Sessions",
            Self::Ticket => "Tickets",
            Self::Project => "Projects",
            Self::File => "Files",
        }
    }
}

impl Target {
    /// Identifies the target among the recent ones.
    pub(crate) fn key(&self) -> String {
        match self {
            Self::Session(id) => format!("session:{id}"),
            Self::Ticket(id) => format!("ticket:{id}"),
            Self::Project(id) => format!("project:{id}"),
            Self::Home => "home".into(),
            Self::AllBoards => "all-boards".into(),
            Self::Automations => "automations".into(),
            Self::File(path) => format!("file:{path}"),
            Self::Action(action) => match action {
                PaletteAction::OpenSettings => "action:open-settings".into(),
                PaletteAction::NewTicket { project } => format!("action:new-ticket:{project}"),
                PaletteAction::NewAutomation => "action:new-automation".into(),
                PaletteAction::RunAutomation { id } => format!("action:run-automation:{id}"),
                PaletteAction::OpenCanvasTool(tool) => {
                    format!("action:canvas:{}", tool.label().to_lowercase())
                }
                PaletteAction::OpenKanban => "action:open-kanban".into(),
                PaletteAction::MoveTicketToNextStage => "action:move-ticket".into(),
                PaletteAction::ToggleCodeReview => "action:code-review".into(),
                PaletteAction::ToggleSidebar => "action:toggle-sidebar".into(),
                PaletteAction::ToggleCanvas => "action:toggle-canvas".into(),
                PaletteAction::FindInConversation => "action:find".into(),
                PaletteAction::FocusComposer => "action:focus-composer".into(),
                PaletteAction::AddProjectFromFolder => "action:add-project".into(),
                PaletteAction::CloneFromGitHub => "action:clone".into(),
                // Kept from when New Project started from an idea: saved
                // palette recents refer to this key.
                PaletteAction::NewProject => "action:new-project-idea".into(),
                PaletteAction::PowerWhenDone(action) => format!("action:power:{}", action.key()),
                PaletteAction::CancelPowerWhenDone => "action:power:cancel".into(),
                PaletteAction::NewChat => "action:new-chat".into(),
                PaletteAction::AskChat { .. } => "action:ask-chat".into(),
                PaletteAction::AskAboutSession { .. } => "action:ask-about-session".into(),
                PaletteAction::OpenSideChat { id } => format!("action:side-chat:{id}"),
            },
        }
    }

    pub(crate) fn kind(&self) -> Kind {
        match self {
            Self::Action(PaletteAction::OpenSideChat { .. }) => Kind::Chat,
            Self::Action(_) => Kind::Action,
            Self::File(_) => Kind::File,
            Self::Session(_) => Kind::Session,
            Self::Ticket(_) => Kind::Ticket,
            Self::Project(_) | Self::Home | Self::AllBoards | Self::Automations => Kind::Project,
        }
    }
}

/// A row of the palette.
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub target: Target,
    pub title: String,
    /// Shown muted after the title, and matched less strongly.
    pub detail: String,
    /// The entry's shortcut, in `Keystroke::parse` syntax.
    pub keys: &'static [&'static str],
    /// What the sessions behind the entry are up to.
    pub status: Status,
    /// How many of them wait for you.
    pub waiting: usize,
    /// The project's picture.
    pub icon: Option<PathBuf>,
    /// The sidebar shows it already.
    pub current: bool,
    /// How Git sees the file.
    pub git: Option<FileStatus>,
}

impl Entry {
    pub(crate) fn new(target: Target, title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            target,
            title: title.into(),
            detail: detail.into(),
            keys: &[],
            status: Status::Idle,
            waiting: 0,
            icon: None,
            current: false,
            git: None,
        }
    }

    pub(crate) fn file(hit: &crate::file_index::Hit) -> Self {
        let target = Target::File(hit.path.clone());
        Self {
            git: hit.status,
            ..Self::new(target, hit.name(), hit.folder())
        }
    }

    pub(crate) fn status(mut self, status: Status, waiting: usize) -> Self {
        self.status = status;
        self.waiting = waiting;
        self
    }

    pub(crate) fn keys(mut self, keys: &'static [&'static str]) -> Self {
        self.keys = keys;
        self
    }
}

/// A heading and the indexes of its entries, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Section {
    pub heading: String,
    pub entries: Vec<usize>,
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '/' | '.' | ':' | '·' | '(' | '[')
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// How well `query` matches `text` as a subsequence, ignoring case and the
/// query's spaces; `None` when some character is missing. Matches at the
/// start and at word starts, and consecutive ones, score higher; gaps cost.
pub(crate) fn score(query: &str, text: &str) -> Option<i32> {
    const MATCH: i32 = 1;
    const START: i32 = 8;
    const WORD_START: i32 = 6;
    const CAMEL: i32 = 5;
    const CONSECUTIVE: i32 = 5;

    let query: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(lower)
        .collect();
    if query.is_empty() {
        return Some(0);
    }
    let text: Vec<char> = text.chars().collect();
    let folded: Vec<char> = text.iter().copied().map(lower).collect();
    let bonus = |j: usize| -> i32 {
        if j == 0 {
            return START;
        }
        let (prev, c) = (text[j - 1], text[j]);
        if is_separator(prev) {
            WORD_START
        } else if prev.is_lowercase() && c.is_uppercase() {
            CAMEL
        } else {
            0
        }
    };
    // `row[j]`: the best score with the current query character at `j`.
    let mut row: Vec<Option<i32>> = folded
        .iter()
        .enumerate()
        .map(|(j, &c)| (c == query[0]).then(|| MATCH + bonus(j) - (j.min(8) as i32) / 2))
        .collect();
    for &q in &query[1..] {
        let mut next = vec![None; folded.len()];
        // The best `row[k] + k` over k < j - 1, for gaps costing one per character.
        let mut best_gapped: Option<i32> = None;
        for j in 1..folded.len() {
            if j >= 2
                && let Some(s) = row[j - 2]
            {
                let s = s + (j - 2) as i32;
                best_gapped = Some(best_gapped.map_or(s, |b| b.max(s)));
            }
            if folded[j] != q {
                continue;
            }
            let adjacent = row[j - 1].map(|s| s + CONSECUTIVE);
            let gapped = best_gapped.map(|b| b - (j as i32 - 1));
            let before = match (adjacent, gapped) {
                (Some(a), Some(g)) => Some(a.max(g)),
                (a, g) => a.or(g),
            };
            next[j] = before.map(|s| s + MATCH + bonus(j));
        }
        row = next;
    }
    row.into_iter().flatten().max()
}

/// The parts of `text` that `query` matches, to be marked: all of it in one
/// piece where it's there, else its characters in order. Empty when `text`
/// isn't what matched.
pub(crate) fn marks(query: &str, text: &str) -> Vec<std::ops::Range<usize>> {
    let query: Vec<char> = query.trim().chars().map(lower).collect();
    if query.is_empty() {
        return Vec::new();
    }
    let text: Vec<(usize, char)> = text.char_indices().collect();
    let range = |ix: usize| text[ix].0..text[ix].0 + text[ix].1.len_utf8();
    let whole = text
        .windows(query.len())
        .position(|part| part.iter().zip(&query).all(|((_, c), q)| lower(*c) == *q));
    if let Some(at) = whole {
        let end = range(at + query.len() - 1).end;
        return std::iter::once(range(at).start..end).collect();
    }
    let mut marks: Vec<std::ops::Range<usize>> = Vec::new();
    let mut from = 0;
    for q in query.into_iter().filter(|q| !q.is_whitespace()) {
        let Some(found) = (from..text.len()).find(|&ix| lower(text[ix].1) == q) else {
            return Vec::new();
        };
        match marks.last_mut() {
            Some(last) if last.end == range(found).start => last.end = range(found).end,
            _ => marks.push(range(found)),
        }
        from = found + 1;
    }
    marks
}

/// The entry's score for `query`: its title's, or its detail's for less.
fn entry_score(entry: &Entry, query: &str) -> Option<i32> {
    const DETAIL_PENALTY: i32 = 4;
    const SUBSTRING: i32 = 3;
    let title = score(query, &entry.title).map(|s| {
        let contiguous = entry
            .title
            .to_lowercase()
            .contains(query.trim().to_lowercase().as_str());
        if contiguous { s + SUBSTRING } else { s }
    });
    let detail = score(query, &entry.detail).map(|s| s - DETAIL_PENALTY);
    match (title, detail) {
        (Some(t), Some(d)) => Some(t.max(d)),
        (t, d) => t.or(d),
    }
}

/// The palette's sections for `query`. Without one: the projects as listed,
/// so switching is a keystroke away, then the other entries of `recent` (keys,
/// most recent first), then each kind's other entries. With one: projects
/// named like it on top, then the rest of the matches, best first, the more
/// recent winning ties.
pub(crate) fn rank(entries: &[Entry], query: &str, recent: &[String]) -> Vec<Section> {
    let recency: HashMap<&str, usize> = recent
        .iter()
        .enumerate()
        .rev()
        .map(|(ix, key)| (key.as_str(), ix))
        .collect();
    let keys: Vec<String> = entries.iter().map(|e| e.target.key()).collect();
    if query.trim().is_empty() {
        let by_key: HashMap<&str, usize> = keys
            .iter()
            .enumerate()
            .map(|(ix, key)| (key.as_str(), ix))
            .collect();
        let is_project = |ix: &usize| entries[*ix].target.kind() == Kind::Project;
        let mut shown = std::collections::HashSet::new();
        let recent: Vec<usize> = recent
            .iter()
            .filter_map(|key| by_key.get(key.as_str()).copied())
            .filter(|ix| !is_project(ix))
            .filter(|ix| shown.insert(*ix))
            .take(RECENT_SHOWN)
            .collect();
        let mut sections = vec![
            Section {
                heading: Kind::Project.heading().into(),
                entries: (0..entries.len())
                    .filter(is_project)
                    .take(SECTION_LIMIT)
                    .collect(),
            },
            Section {
                heading: "Recent".into(),
                entries: recent,
            },
        ];
        for kind in Kind::REST {
            sections.push(Section {
                heading: kind.heading().into(),
                entries: (0..entries.len())
                    .filter(|ix| entries[*ix].target.kind() == kind && !shown.contains(ix))
                    .take(SECTION_LIMIT)
                    .collect(),
            });
        }
        sections.retain(|s| !s.entries.is_empty());
        return sections;
    }
    let mut hits: Vec<(i32, usize)> = entries
        .iter()
        .enumerate()
        .filter_map(|(ix, entry)| entry_score(entry, query).map(|s| (s, ix)))
        .collect();
    hits.sort_by_cached_key(|&(score, ix)| {
        let entry = &entries[ix];
        (
            std::cmp::Reverse(score),
            recency
                .get(keys[ix].as_str())
                .copied()
                .unwrap_or(usize::MAX),
            entry.target.kind(),
            entry.title.to_lowercase(),
        )
    });
    // A project only leads for its name: a path can match nearly anything.
    let (mut projects, mut results): (Vec<usize>, Vec<usize>) =
        hits.into_iter().map(|(_, ix)| ix).partition(|ix| {
            let entry = &entries[*ix];
            entry.target.kind() == Kind::Project && score(query, &entry.title).is_some()
        });
    projects.truncate(RESULTS_LIMIT);
    results.truncate(RESULTS_LIMIT);
    let mut sections = vec![
        Section {
            heading: Kind::Project.heading().into(),
            entries: projects,
        },
        Section {
            heading: "Results".into(),
            entries: results,
        },
    ];
    sections.retain(|s| !s.entries.is_empty());
    sections
}

/// Puts `key` first among the recent targets.
pub(crate) fn remember(recent: &mut Vec<String>, key: String) {
    recent.retain(|k| *k != key);
    recent.insert(0, key);
    recent.truncate(RECENT_LIMIT);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(action: PaletteAction, title: &str) -> Entry {
        Entry::new(Target::Action(action), title, "")
    }

    fn entries() -> Vec<Entry> {
        vec![
            action(
                PaletteAction::OpenCanvasTool(CanvasTool::Terminal),
                "Open terminal",
            ),
            action(
                PaletteAction::NewTicket {
                    project: "p1".into(),
                },
                "New ticket",
            ),
            action(PaletteAction::OpenSettings, "Open settings"),
            Entry::new(Target::Session("s1".into()), "Release notes", "Automation"),
            Entry::new(
                Target::Ticket("t1".into()),
                "Fix the login bug",
                "Girard · In Progress",
            ),
            Entry::new(Target::Project("p1".into()), "Girard", "~/Repos/girard"),
        ]
    }

    fn titles(entries: &[Entry], sections: &[Section]) -> Vec<String> {
        sections
            .iter()
            .flat_map(|s| s.entries.iter().map(|ix| entries[*ix].title.clone()))
            .collect()
    }

    #[test]
    fn matches_subsequences_ignoring_case_and_spaces() {
        assert!(score("nt", "New ticket").is_some());
        assert!(score("NEW TIC", "New ticket").is_some());
        assert!(score("ntk", "New ticket").is_some());
        assert!(score("tn", "New ticket").is_none());
        assert!(score("xyz", "New ticket").is_none());
        assert_eq!(score("", "anything"), Some(0));
    }

    #[test]
    fn marks_what_matched() {
        let one = |range| Vec::from([range]);
        assert_eq!(marks("COMP", "girard-composer"), one(7..11));
        assert_eq!(marks("nt", "New ticket"), [0..1, 4..5]);
        assert_eq!(marks("ntic", "New ticket"), [0..1, 4..7]);
        assert_eq!(marks("é", "Café"), one(3..5));
        assert!(marks("zz", "New ticket").is_empty());
        assert!(marks(" ", "New ticket").is_empty());
    }

    #[test]
    fn word_starts_and_runs_beat_scattered_matches() {
        assert!(score("nt", "New ticket") > score("nt", "Open terminal"));
        assert!(score("set", "Open settings") > score("set", "Release notes"));
        assert!(score("log", "Fix the login bug") > score("log", "Clean old gateway"));
        assert!(score("cb", "CloneBranch") > score("cb", "Clonebranch"));
    }

    #[test]
    fn a_query_ranks_the_best_match_first() {
        let entries = entries();
        let ranked = rank(&entries, "nt", &[]);
        assert_eq!(ranked.len(), 1);
        assert_eq!(titles(&entries, &ranked)[0], "New ticket");
        // Details match too, below titles.
        let ranked = rank(&entries, "in progress", &[]);
        assert_eq!(titles(&entries, &ranked), ["Fix the login bug"]);
        assert!(rank(&entries, "zzz", &[]).is_empty());
    }

    #[test]
    fn recent_targets_lead_without_a_query() {
        let entries = entries();
        let recent = vec![
            "ticket:t1".to_string(),
            "gone:x".into(),
            "action:open-settings".into(),
        ];
        let ranked = rank(&entries, "", &recent);
        let headings: Vec<_> = ranked.iter().map(|s| s.heading.as_str()).collect();
        // The only ticket is recent, so its section is left out.
        assert_eq!(headings, ["Projects", "Recent", "Actions", "Sessions"]);
        assert_eq!(
            titles(&entries, &ranked[1..2]),
            ["Fix the login bug", "Open settings"]
        );
        // Not listed again under their kind.
        assert_eq!(
            titles(&entries, &ranked[2..3]),
            ["Open terminal", "New ticket"]
        );
    }

    #[test]
    fn projects_come_first_in_their_listed_order_and_never_as_recent() {
        let mut entries = entries();
        entries.push(Entry::new(Target::Automations, "Automations", ""));
        entries.push(Entry::new(
            Target::Project("p2".into()),
            "Infra",
            "~/Repos/infra",
        ));
        let recent = vec!["project:p2".to_string(), "project:p1".into()];
        let ranked = rank(&entries, "", &recent);
        assert_eq!(ranked[0].heading, "Projects");
        assert_eq!(
            titles(&entries, &ranked[..1]),
            ["Girard", "Automations", "Infra"]
        );
        assert!(ranked.iter().all(|s| s.heading != "Recent"));
    }

    #[test]
    fn a_project_named_like_the_query_stays_on_top() {
        let mut entries = entries();
        entries.push(Entry::new(
            Target::Project("p2".into()),
            "Infra",
            "~/Repos/infra",
        ));
        entries.push(Entry::new(Target::Session("s2".into()), "Info", "Girard"));
        entries.push(Entry::new(Target::Session("s3".into()), "Inf", "Girard"));
        let ranked = rank(&entries, "inf", &[]);
        assert_eq!(ranked[0].heading, "Projects");
        assert_eq!(titles(&entries, &ranked[..1]), ["Infra"]);
        assert_eq!(ranked[1].heading, "Results");
        assert_eq!(titles(&entries, &ranked[1..2])[0], "Inf");
        // Only its path matches here, so it doesn't lead.
        let ranked = rank(&entries, "repos", &[]);
        assert!(ranked.iter().all(|s| s.heading != "Projects"));
        assert_eq!(titles(&entries, &ranked).len(), 2);
    }

    #[test]
    fn a_project_named_like_the_query_survives_the_results_limit() {
        let mut entries: Vec<Entry> = (0..RESULTS_LIMIT * 2)
            .map(|ix| Entry::new(Target::Session(format!("s{ix}")), format!("inf {ix}"), ""))
            .collect();
        entries.push(Entry::new(
            Target::Project("p".into()),
            "Some inf project",
            "",
        ));
        let ranked = rank(&entries, "inf", &[]);
        assert_eq!(ranked[0].heading, "Projects");
        assert_eq!(titles(&entries, &ranked[..1]), ["Some inf project"]);
        assert_eq!(ranked[1].entries.len(), RESULTS_LIMIT);
    }

    #[test]
    fn recency_breaks_ties() {
        let entries = vec![
            Entry::new(Target::Session("a".into()), "Notes", ""),
            Entry::new(Target::Session("b".into()), "Notes", ""),
        ];
        let ranked = rank(&entries, "notes", &["session:b".into()]);
        assert_eq!(ranked[0].entries, [1, 0]);
    }

    #[test]
    fn remember_moves_to_the_front_and_caps() {
        let mut recent: Vec<String> = (0..RECENT_LIMIT).map(|i| i.to_string()).collect();
        remember(&mut recent, "5".into());
        assert_eq!(recent[0], "5");
        assert_eq!(recent.len(), RECENT_LIMIT);
        assert_eq!(recent.iter().filter(|k| *k == "5").count(), 1);
        remember(&mut recent, "new".into());
        assert_eq!(recent[0], "new");
        assert_eq!(recent.len(), RECENT_LIMIT);
        assert!(!recent.contains(&(RECENT_LIMIT - 1).to_string()));
    }
}
