//! What each project keeps on disk, for Settings › Disk usage, and the
//! cleanups that remove what nothing uses any more. No UI here.

use std::collections::{HashMap, HashSet};
use std::io::BufRead as _;
use std::path::{Path, PathBuf};

use agent_core::HarnessKind;
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use providers::api_cost::{conversation_logs, disk_size};

/// What the space is used for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Worktrees,
    OrphanedWorktrees,
    TicketsAndChats,
    CliLogs,
    OrphanedCliLogs,
    Other,
}

impl Category {
    pub const ALL: [Category; 6] = [
        Self::Worktrees,
        Self::OrphanedWorktrees,
        Self::TicketsAndChats,
        Self::CliLogs,
        Self::OrphanedCliLogs,
        Self::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Worktrees => "Worktrees",
            Self::OrphanedWorktrees => "Orphaned worktrees",
            Self::TicketsAndChats => "Tickets & chats",
            Self::CliLogs => "CLI logs",
            Self::OrphanedCliLogs => "Orphaned logs",
            Self::Other => "Other",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

/// A project as the measurement needs it.
#[derive(Clone, Debug)]
pub struct ProjectDisk {
    pub id: String,
    pub name: String,
    pub repo: PathBuf,
}

#[derive(Clone, Debug)]
pub struct TicketDisk {
    pub id: String,
    pub project_id: String,
    pub worktree: PathBuf,
    /// Done and deletable now: the one-click cleanup takes it.
    pub done: bool,
}

#[derive(Clone, Debug)]
pub struct SessionDisk {
    pub id: String,
    /// Its project: its own, its ticket's or its automation's.
    pub project_id: Option<String>,
    /// The ticket it works on or reviews.
    pub ticket_id: Option<String>,
    pub conversations: Vec<(HarnessKind, String)>,
    /// A chat or automation run the old-chats cleanup may delete.
    pub chat: bool,
    pub updated_at: DateTime<Utc>,
}

/// Everything the measurement reads, taken on the UI thread.
#[derive(Clone, Debug)]
pub struct DiskInput {
    pub data_dir: PathBuf,
    pub projects: Vec<ProjectDisk>,
    pub tickets: Vec<TicketDisk>,
    pub sessions: Vec<SessionDisk>,
    /// Each harness's own folder, for the logs nothing here owns.
    pub harness_dirs: Vec<(HarnessKind, PathBuf)>,
    /// The board didn't load, so which tickets exist isn't known: nothing
    /// counts as orphaned.
    pub board_unreadable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChatDisk {
    pub id: String,
    pub updated_at: DateTime<Utc>,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectReport {
    /// `None` for what removed projects left behind.
    pub id: Option<String>,
    pub name: String,
    /// Bytes by [`Category::ALL`] order.
    pub sizes: [u64; 6],
    /// Done tickets and what deleting each frees.
    pub done_tickets: Vec<(String, u64)>,
    pub orphan_worktrees: Vec<(PathBuf, u64)>,
    pub orphan_logs: Vec<(PathBuf, u64)>,
    pub chats: Vec<ChatDisk>,
}

impl ProjectReport {
    fn new(id: Option<String>, name: String) -> Self {
        Self {
            id,
            name,
            sizes: [0; 6],
            done_tickets: Vec::new(),
            orphan_worktrees: Vec::new(),
            orphan_logs: Vec::new(),
            chats: Vec::new(),
        }
    }

    pub fn size(&self, category: Category) -> u64 {
        self.sizes[category.index()]
    }

    pub fn total(&self) -> u64 {
        self.sizes.iter().sum()
    }

    fn add(&mut self, category: Category, bytes: u64) {
        self.sizes[category.index()] += bytes;
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DiskReport {
    pub measured_at: DateTime<Utc>,
    /// Largest first; removed projects' leftovers last.
    pub projects: Vec<ProjectReport>,
    /// Images, the browser's own state, prices, the archive.
    pub shared: u64,
}

impl DiskReport {
    pub fn total(&self) -> u64 {
        self.projects.iter().map(|p| p.total()).sum::<u64>() + self.shared
    }

    /// Bytes in `category` over all projects; `Other` includes what they
    /// share.
    pub fn size(&self, category: Category) -> u64 {
        let sum: u64 = self.projects.iter().map(|p| p.size(category)).sum();
        if category == Category::Other {
            sum + self.shared
        } else {
            sum
        }
    }
}

/// The name of what removed projects left behind.
pub const REMOVED: &str = "Removed projects";

fn is_uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok() && s.len() == 36
}

/// A worktree path's project and ticket ids, when it is
/// `<data>/worktrees/<project>/<ticket>[/…]`.
fn worktree_ids(worktrees: &Path, path: &Path) -> Option<(String, String)> {
    let mut parts = path.strip_prefix(worktrees).ok()?.components();
    let project = parts.next()?.as_os_str().to_str()?.to_string();
    let ticket = parts.next()?.as_os_str().to_str()?.to_string();
    (is_uuid(&project) && is_uuid(&ticket)).then_some((project, ticket))
}

/// How Claude Code names a project folder after its working directory:
/// every character but ASCII letters and digits becomes `-`.
fn claude_dir_name(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The project and ticket ids a Claude Code project folder named `name`
/// belongs to, when it was a Girard worktree's.
fn claude_worktree_ids(prefix: &str, name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix(prefix)?.strip_prefix('-')?;
    let (project, rest) = (rest.get(..36)?, rest.get(36..)?);
    let ticket = rest.strip_prefix('-')?.get(..36)?;
    (is_uuid(project) && is_uuid(ticket)).then(|| (project.to_string(), ticket.to_string()))
}

/// The working directory a Codex rollout started in, from its first line.
fn codex_cwd(path: &Path) -> Option<PathBuf> {
    let file = std::fs::File::open(path).ok()?;
    let mut line = String::new();
    std::io::BufReader::new(file).read_line(&mut line).ok()?;
    let v: serde_json::Value = serde_json::from_str(&line).ok()?;
    v["payload"]["cwd"].as_str().map(PathBuf::from)
}

/// The working directory in a Copilot CLI session's `workspace.yaml`.
fn copilot_cwd(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join("workspace.yaml")).ok()?;
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("cwd:")?.trim();
        Some(PathBuf::from(value.trim_matches(['"', '\''])))
    })
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

/// The ids of the tickets saved under `data`, readable or not.
fn saved_tickets(data: &Path) -> HashSet<String> {
    std::fs::read_dir(data.join("tickets"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.strip_suffix(".json").map(str::to_string)
        })
        .collect()
}

/// Measures `input`. Blocking: it walks every worktree.
pub fn measure(input: &DiskInput) -> DiskReport {
    let data = &input.data_dir;
    let worktrees = data.join("worktrees");
    let mut reports: Vec<ProjectReport> = input
        .projects
        .iter()
        .map(|p| ProjectReport::new(Some(p.id.clone()), p.name.clone()))
        .collect();
    let mut removed = ProjectReport::new(None, REMOVED.to_string());
    let index: HashMap<&str, usize> = input
        .projects
        .iter()
        .enumerate()
        .map(|(ix, p)| (p.id.as_str(), ix))
        .collect();
    // A ticket whose file Girard couldn't read still owns its worktree.
    let saved = saved_tickets(data);
    let live_tickets: HashSet<&str> = input
        .tickets
        .iter()
        .map(|t| t.id.as_str())
        .chain(saved.iter().map(String::as_str))
        .collect();
    let orphans_known = !input.board_unreadable;
    let live_conversations: HashSet<&str> = input
        .sessions
        .iter()
        .flat_map(|s| s.conversations.iter().map(|(_, id)| id.as_str()))
        .collect();
    // A project's index in `reports`, or `usize::MAX` for `removed`.
    let report = |project: Option<&str>| -> usize {
        project
            .and_then(|id| index.get(id).copied())
            .unwrap_or(usize::MAX)
    };
    macro_rules! target {
        ($ix:expr) => {
            if $ix == usize::MAX {
                &mut removed
            } else {
                &mut reports[$ix]
            }
        };
    }

    // Worktrees: live tickets' and the folders no ticket owns.
    for ticket in &input.tickets {
        let ix = report(Some(&ticket.project_id));
        target!(ix).add(Category::Worktrees, disk_size(&ticket.worktree));
    }
    for project_dir in std::fs::read_dir(&worktrees)
        .into_iter()
        .flatten()
        .flatten()
    {
        let project_id = project_dir.file_name().to_string_lossy().to_string();
        if !is_uuid(&project_id) {
            continue;
        }
        let ix = report(Some(&project_id));
        for ticket_dir in std::fs::read_dir(project_dir.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = ticket_dir.file_name().to_string_lossy().to_string();
            if !orphans_known || !is_uuid(&name) || live_tickets.contains(name.as_str()) {
                continue;
            }
            let size = disk_size(&ticket_dir.path());
            let r = target!(ix);
            r.add(Category::OrphanedWorktrees, size);
            r.orphan_worktrees.push((ticket_dir.path(), size));
        }
    }

    // Girard's own records and the harnesses' logs of them.
    let mut ticket_bytes: HashMap<&str, u64> = HashMap::new();
    for ticket in &input.tickets {
        let size = disk_size(&data.join("tickets").join(format!("{}.json", ticket.id)));
        *ticket_bytes.entry(&ticket.id).or_default() += size;
        let ix = report(Some(&ticket.project_id));
        target!(ix).add(Category::TicketsAndChats, size);
    }
    for session in &input.sessions {
        let records = disk_size(&data.join("sessions").join(format!("{}.json", session.id)))
            + disk_size(
                &data
                    .join("sessions")
                    .join("meta")
                    .join(format!("{}.json", session.id)),
            );
        let logs: u64 = session
            .conversations
            .iter()
            .flat_map(|(kind, id)| conversation_logs(*kind, id))
            .map(|p| disk_size(&p))
            .sum();
        let ix = report(session.project_id.as_deref());
        let r = target!(ix);
        r.add(Category::TicketsAndChats, records);
        r.add(Category::CliLogs, logs);
        if let Some(ticket) = &session.ticket_id {
            *ticket_bytes.entry(ticket.as_str()).or_default() += records + logs;
        }
        if session.chat {
            r.chats.push(ChatDisk {
                id: session.id.clone(),
                updated_at: session.updated_at,
                size: records + logs,
            });
        }
    }
    for ticket in input.tickets.iter().filter(|t| t.done) {
        let ix = report(Some(&ticket.project_id));
        let size = ticket_bytes.get(ticket.id.as_str()).copied().unwrap_or(0);
        target!(ix).done_tickets.push((ticket.id.clone(), size));
    }

    // Harness logs from worktrees no ticket owns any more.
    let orphan = |reports: &mut Vec<ProjectReport>,
                  removed: &mut ProjectReport,
                  project: &str,
                  path: PathBuf| {
        let size = disk_size(&path);
        let r = match index.get(project) {
            Some(ix) => &mut reports[*ix],
            None => removed,
        };
        r.add(Category::OrphanedCliLogs, size);
        r.orphan_logs.push((path, size));
    };
    let prefix = claude_dir_name(&worktrees);
    let harness_dirs = if orphans_known {
        input.harness_dirs.as_slice()
    } else {
        &[]
    };
    for (kind, dir) in harness_dirs {
        match kind {
            HarnessKind::ClaudeCode => {
                let projects = std::fs::read_dir(dir.join("projects"));
                for entry in projects.into_iter().flatten().flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if let Some((project, ticket)) = claude_worktree_ids(&prefix, &name)
                        && !live_tickets.contains(ticket.as_str())
                    {
                        orphan(&mut reports, &mut removed, &project, entry.path());
                    }
                }
            }
            HarnessKind::Codex => {
                let mut files = Vec::new();
                for sub in ["sessions", "archived_sessions"] {
                    files_under(&dir.join(sub), &mut files);
                }
                for file in files {
                    let name = file.file_name().unwrap_or_default().to_string_lossy();
                    let Some(id) = name
                        .strip_suffix(".jsonl")
                        .and_then(|n| n.get(n.len().saturating_sub(36)..))
                    else {
                        continue;
                    };
                    if live_conversations.contains(id) {
                        continue;
                    }
                    if let Some(cwd) = codex_cwd(&file)
                        && let Some((project, ticket)) = worktree_ids(&worktrees, &cwd)
                        && !live_tickets.contains(ticket.as_str())
                    {
                        orphan(&mut reports, &mut removed, &project, file);
                    }
                }
            }
            // Its conversations live in Girard's data folder and go with
            // their sessions.
            HarnessKind::Girard => {}
            HarnessKind::CopilotCli => {
                let states = std::fs::read_dir(dir.join("session-state"));
                for entry in states.into_iter().flatten().flatten() {
                    let id = entry.file_name().to_string_lossy().to_string();
                    if live_conversations.contains(id.as_str()) {
                        continue;
                    }
                    if let Some(cwd) = copilot_cwd(&entry.path())
                        && let Some((project, ticket)) = worktree_ids(&worktrees, &cwd)
                        && !live_tickets.contains(ticket.as_str())
                    {
                        orphan(&mut reports, &mut removed, &project, entry.path());
                    }
                }
            }
        }
    }

    // Each project's browser profile; the rest is shared.
    let browser = data.join("browser").join("cef");
    let mut scoped = 0;
    for (ix, p) in input.projects.iter().enumerate() {
        let size = disk_size(&browser.join(format!("scope-{}", p.id)));
        scoped += size;
        reports[ix].add(Category::Other, size);
    }
    let mut shared = disk_size(&browser).saturating_sub(scoped);
    for name in [
        "images",
        "run",
        "api-prices.json",
        "girard.db",
        "girard.db-wal",
    ] {
        shared += disk_size(&data.join(name));
    }
    shared += disk_size(&worktrees.join(".trash"));

    reports.sort_by_key(|r| std::cmp::Reverse(r.total()));
    reports.retain(|r| !r.is_empty());
    if !removed.is_empty() {
        reports.push(removed);
    }
    DiskReport {
        measured_at: Utc::now(),
        projects: reports,
        shared,
    }
}

/// Deletes orphaned worktree folders `paths`, each under `<data>/worktrees`
/// and owned by no ticket in `live`; `repos` are the projects' repositories
/// by project id. Returns the bytes freed and the first failure.
pub fn remove_orphan_worktrees(
    data_dir: &Path,
    paths: &[PathBuf],
    live: &HashSet<String>,
    repos: &HashMap<String, PathBuf>,
) -> (u64, Option<anyhow::Error>) {
    let worktrees = data_dir.join("worktrees");
    let mut freed = 0;
    let mut first = None;
    for path in paths {
        let result = (|| -> Result<u64> {
            let Some((project, ticket)) = worktree_ids(&worktrees, path) else {
                bail!("{} isn't a Girard worktree", path.display());
            };
            if path.parent().and_then(Path::parent) != Some(worktrees.as_path()) {
                bail!("{} isn't a Girard worktree", path.display());
            }
            if live.contains(&ticket) || saved_tickets(data_dir).contains(&ticket) {
                bail!("A ticket still uses {}", path.display());
            }
            crate::kanban::hooks::ensure_no_processes(path)?;
            let size = disk_size(path);
            crate::kanban::trash::remove_orphan(repos.get(&project).map(PathBuf::as_path), path)?;
            Ok(size)
        })();
        match result {
            Ok(size) => freed += size,
            Err(e) => {
                first.get_or_insert(e);
            }
        }
    }
    (freed, first)
}

/// Deletes orphaned harness logs `paths`, each inside one of
/// `harness_dirs`.
pub fn remove_orphan_logs(
    paths: &[PathBuf],
    harness_dirs: &[(HarnessKind, PathBuf)],
) -> Result<u64> {
    for path in paths {
        let inside = harness_dirs
            .iter()
            .any(|(_, dir)| path.starts_with(dir) && path != dir);
        if !inside || path.components().any(|c| c.as_os_str() == "..") {
            bail!("{} isn't an agent log", path.display());
        }
    }
    providers::api_cost::remove_logs(paths)
}

/// `bytes` for people: 14.8 GB, 520 MB.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000. && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} B"),
        _ if value < 10. => format!("{value:.1} {}", UNITS[unit]),
        _ => format!("{value:.0} {}", UNITS[unit]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "4d7f47fc-0772-494f-9f34-781d81535341";
    const LIVE: &str = "811666b3-ef0e-45aa-b5da-9906574e3956";
    const GONE: &str = "11111111-2222-4333-8444-555555555555";
    const OTHER_PROJECT: &str = "99999999-2222-4333-8444-555555555555";

    fn write(path: &Path, bytes: usize) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    fn input(root: &Path) -> DiskInput {
        let data = root.join("data");
        let worktrees = data.join("worktrees");
        write(&worktrees.join(P).join(LIVE).join("src.rs"), 100);
        write(
            &worktrees.join(P).join(GONE).join("target").join("big"),
            1000,
        );
        write(&worktrees.join(OTHER_PROJECT).join(GONE).join("f"), 7);
        write(&worktrees.join(".trash").join("x"), 3);
        write(&data.join("tickets").join(format!("{LIVE}.json")), 10);
        write(&data.join("sessions").join("s1.json"), 20);
        write(&data.join("sessions").join("chat.json"), 30);
        write(&data.join("images").join("a.png"), 5);
        write(
            &data
                .join("browser")
                .join("cef")
                .join(format!("scope-{P}"))
                .join("c"),
            40,
        );
        let claude = root.join("claude");
        let encoded = claude_dir_name(&worktrees);
        write(
            &claude
                .join("projects")
                .join(format!("{encoded}-{P}-{GONE}"))
                .join("old.jsonl"),
            50,
        );
        write(
            &claude
                .join("projects")
                .join(format!("{encoded}-{P}-{LIVE}"))
                .join("c1.jsonl"),
            60,
        );
        write(
            &claude
                .join("projects")
                .join("-home-me-elsewhere")
                .join("x.jsonl"),
            70,
        );
        DiskInput {
            data_dir: data,
            projects: vec![ProjectDisk {
                id: P.into(),
                name: "girard".into(),
                repo: root.join("repo"),
            }],
            tickets: vec![TicketDisk {
                id: LIVE.into(),
                project_id: P.into(),
                worktree: worktrees.join(P).join(LIVE),
                done: true,
            }],
            sessions: vec![
                SessionDisk {
                    id: "s1".into(),
                    project_id: Some(P.into()),
                    ticket_id: Some(LIVE.into()),
                    conversations: Vec::new(),
                    chat: false,
                    updated_at: Utc::now(),
                },
                SessionDisk {
                    id: "chat".into(),
                    project_id: Some(P.into()),
                    ticket_id: None,
                    conversations: Vec::new(),
                    chat: true,
                    updated_at: Utc::now(),
                },
            ],
            harness_dirs: vec![(HarnessKind::ClaudeCode, claude)],
            board_unreadable: false,
        }
    }

    #[test]
    fn space_is_sorted_into_projects_and_categories() {
        let root = tempfile::tempdir().unwrap();
        let input = input(root.path());
        let report = measure(&input);
        assert_eq!(report.projects.len(), 2);
        let girard = &report.projects[0];
        assert_eq!(girard.name, "girard");
        assert_eq!(girard.size(Category::Worktrees), 100);
        assert_eq!(girard.size(Category::OrphanedWorktrees), 1000);
        assert_eq!(girard.size(Category::TicketsAndChats), 60);
        assert_eq!(girard.size(Category::OrphanedCliLogs), 50);
        assert_eq!(girard.size(Category::Other), 40);
        assert_eq!(girard.done_tickets, vec![(LIVE.to_string(), 30)]);
        assert_eq!(girard.chats.len(), 1);
        assert_eq!(girard.chats[0].size, 30);
        let removed = &report.projects[1];
        assert_eq!(removed.name, REMOVED);
        assert_eq!(removed.size(Category::OrphanedWorktrees), 7);
        // Images and the trash; the live ticket's and other folders' Claude
        // logs aren't orphans.
        assert_eq!(report.shared, 8);
        assert_eq!(report.size(Category::Other), 48);
    }

    #[test]
    fn an_unreadable_ticket_or_board_leaves_nothing_orphaned() {
        let root = tempfile::tempdir().unwrap();
        let mut input = input(root.path());
        // The board couldn't parse this ticket, but its file is there.
        write(
            &input.data_dir.join("tickets").join(format!("{GONE}.json")),
            3,
        );
        let report = measure(&input);
        assert!(report.projects[0].orphan_worktrees.is_empty());
        assert!(report.projects[0].orphan_logs.is_empty());
        let gone = input.data_dir.join("worktrees").join(P).join(GONE);
        let (_, error) = remove_orphan_worktrees(
            &input.data_dir,
            std::slice::from_ref(&gone),
            &HashSet::new(),
            &HashMap::new(),
        );
        assert!(error.is_some());
        assert!(gone.exists());

        std::fs::remove_file(input.data_dir.join("tickets").join(format!("{GONE}.json"))).unwrap();
        input.board_unreadable = true;
        input.tickets.clear();
        let report = measure(&input);
        assert!(
            report
                .projects
                .iter()
                .all(|p| p.orphan_worktrees.is_empty())
        );
        assert!(report.projects.iter().all(|p| p.orphan_logs.is_empty()));
    }

    #[test]
    fn claude_folder_names_give_their_worktree() {
        let prefix = claude_dir_name(Path::new("/home/me/.girard/worktrees"));
        assert_eq!(prefix, "-home-me--girard-worktrees");
        assert_eq!(
            claude_worktree_ids(&prefix, &format!("{prefix}-{P}-{GONE}-crates-girard")),
            Some((P.to_string(), GONE.to_string()))
        );
        assert_eq!(claude_worktree_ids(&prefix, &format!("{prefix}-{P}")), None);
        assert_eq!(claude_worktree_ids(&prefix, "-home-me-project"), None);
    }

    #[test]
    fn cleanups_refuse_what_isnt_orphaned() {
        let root = tempfile::tempdir().unwrap();
        let input = input(root.path());
        let worktrees = input.data_dir.join("worktrees");
        let live: HashSet<String> = [LIVE.to_string()].into();
        let (freed, error) = remove_orphan_worktrees(
            &input.data_dir,
            &[
                worktrees.join(P).join(LIVE),
                worktrees.join(".trash"),
                root.path().join("elsewhere"),
            ],
            &live,
            &HashMap::new(),
        );
        assert_eq!(freed, 0);
        assert!(error.is_some());
        assert!(worktrees.join(P).join(LIVE).exists());
        let gone = worktrees.join(P).join(GONE);
        let (freed, error) = remove_orphan_worktrees(
            &input.data_dir,
            std::slice::from_ref(&gone),
            &live,
            &HashMap::new(),
        );
        assert!(error.is_none(), "{error:?}");
        assert_eq!(freed, 1000);
        assert!(!gone.exists());

        let report = measure(&input);
        let logs: Vec<PathBuf> = report.projects[0]
            .orphan_logs
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        assert!(remove_orphan_logs(&[root.path().join("data")], &input.harness_dirs).is_err());
        assert_eq!(remove_orphan_logs(&logs, &input.harness_dirs).unwrap(), 50);
        assert!(measure(&input).projects[0].orphan_logs.is_empty());
    }

    #[test]
    fn bytes_read_like_a_file_manager() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1_500), "1.5 KB");
        assert_eq!(human_bytes(520_000_000), "520 MB");
        assert_eq!(human_bytes(14_800_000_000), "15 GB");
        assert_eq!(human_bytes(9_600_000_000), "9.6 GB");
    }
}
