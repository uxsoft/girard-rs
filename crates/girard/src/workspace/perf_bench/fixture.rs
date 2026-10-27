//! A deterministic data directory for the benches: projects, tickets and
//! sessions with transcripts of realistic shape and size. Transcripts are
//! written as raw JSON in the on-disk format, so the same fixture loads into
//! every version of the in-memory types.

use std::path::Path;

use serde_json::{Value, json};

use crate::kanban::{Stage, Ticket};
use crate::store::{self, AgentSetup, ProjectRecord, SessionRecord, Settings};

/// How much data to generate.
pub struct Spec {
    pub small: usize,
    pub medium: usize,
    pub large: usize,
    pub tickets: usize,
}

impl Spec {
    /// The default, multiplied by `GIRARD_PERF_SCALE` (1 when unset).
    pub fn from_env() -> Self {
        let scale: f64 = std::env::var("GIRARD_PERF_SCALE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1.);
        let n = |base: usize| ((base as f64 * scale).round() as usize).max(1);
        Self {
            small: n(30),
            medium: n(24),
            large: n(6),
            tickets: n(40),
        }
    }
}

/// What [`generate`] wrote.
pub struct Fixture {
    pub sessions: usize,
    pub bytes_on_disk: u64,
    /// Ids of sessions to switch between, never active at startup.
    pub others: Vec<String>,
    pub active: String,
}

/// A seeded xorshift generator, so every run writes the same data.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }
}

const WORDS: &[&str] = &[
    "session",
    "render",
    "window",
    "sidebar",
    "ticket",
    "transcript",
    "parse",
    "layout",
    "cache",
    "token",
    "stream",
    "harness",
    "process",
    "worktree",
    "branch",
    "commit",
    "merge",
    "review",
    "plan",
    "board",
    "canvas",
    "terminal",
    "browser",
    "markdown",
    "image",
    "file",
    "folder",
    "error",
    "result",
    "model",
    "provider",
    "gateway",
    "request",
    "response",
    "update",
    "notify",
    "entity",
    "context",
    "theme",
    "spinner",
    "animation",
    "frame",
    "memory",
    "startup",
    "index",
    "query",
    "match",
    "search",
    "the",
    "a",
    "of",
    "and",
    "to",
    "in",
    "is",
    "for",
    "with",
    "that",
];

/// Text of `lo..=hi` bytes.
fn words_in(rng: &mut Rng, lo: usize, hi: usize) -> String {
    let bytes = rng.range(lo, hi);
    words(rng, bytes)
}

fn words(rng: &mut Rng, bytes: usize) -> String {
    let mut out = String::with_capacity(bytes + 16);
    while out.len() < bytes {
        if !out.is_empty() {
            out.push(if rng.below(14) == 0 { '\n' } else { ' ' });
        }
        out.push_str(WORDS[rng.below(WORDS.len())]);
    }
    out
}

fn code(rng: &mut Rng, lines: usize) -> String {
    (0..lines)
        .map(|ix| {
            format!(
                "    let {}_{ix} = {}(&{}, {});",
                WORDS[rng.below(WORDS.len())],
                WORDS[rng.below(WORDS.len())],
                WORDS[rng.below(WORDS.len())],
                rng.below(1000)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn markdown(rng: &mut Rng, bytes: usize) -> String {
    let mut out = String::new();
    out.push_str("## ");
    out.push_str(&words(rng, 30));
    out.push_str("\n\n");
    out.push_str(&words(rng, bytes / 2));
    out.push_str("\n\n- ");
    out.push_str(&words(rng, 60));
    out.push_str("\n- ");
    out.push_str(&words(rng, 60));
    out.push_str("\n\n```rust\nfn main() {\n");
    out.push_str(&code(rng, 6));
    out.push_str("\n}\n```\n\n");
    out.push_str(&words(rng, bytes / 3));
    out
}

fn tool(rng: &mut Rng, id: &str, huge: bool) -> Value {
    let result_len = if huge {
        rng.range(48 << 10, 160 << 10)
    } else {
        rng.range(600, 6 << 10)
    };
    let (name, input, result) = match rng.below(6) {
        0 => (
            "Bash",
            json!({"command": format!("cargo test -p {} {}", WORDS[rng.below(WORDS.len())], WORDS[rng.below(WORDS.len())]), "description": words(rng, 40)}),
            words(rng, result_len),
        ),
        1 | 2 => (
            "Read",
            json!({"file_path": format!("/repo/src/{}/{}.rs", WORDS[rng.below(WORDS.len())], WORDS[rng.below(WORDS.len())])}),
            code(rng, result_len / 48),
        ),
        3 => (
            "Edit",
            json!({
                "file_path": format!("/repo/src/{}.rs", WORDS[rng.below(WORDS.len())]),
                "old_string": code(rng, 6),
                "new_string": code(rng, 8),
            }),
            "The file has been updated.".to_string(),
        ),
        4 => (
            "Grep",
            json!({"pattern": WORDS[rng.below(WORDS.len())], "path": "/repo/src"}),
            words(rng, result_len / 2),
        ),
        _ => (
            "mcp__girard__list_sessions",
            json!({"project": WORDS[rng.below(WORDS.len())], "limit": rng.below(50), "filter": {"busy": true, "stage": "planning"}}),
            words(rng, result_len),
        ),
    };
    json!({"Tool": {
        "id": id,
        "name": name,
        "input": input,
        "result": result,
        "is_error": rng.below(30) == 0,
        "nested": false,
    }})
}

/// About `target` items of transcript, in turns.
fn transcript(rng: &mut Rng, target: usize, huge_tools: bool) -> Vec<Value> {
    let mut items = Vec::with_capacity(target + 16);
    let mut tool_id = 0;
    let at = chrono::Utc::now() - chrono::Duration::days(3);
    while items.len() < target {
        items.push(json!({"User": {"text": words_in(rng, 120, 700)}}));
        items.push(json!({"Thinking": {"text": words_in(rng, 200, 900)}}));
        for _ in 0..rng.range(3, 9) {
            tool_id += 1;
            let huge = huge_tools && rng.below(40) == 0;
            items.push(tool(rng, &format!("toolu_{tool_id:06}"), huge));
            if rng.below(3) == 0 {
                items.push(json!({"Assistant": {"text": words_in(rng, 80, 300)}}));
            }
        }
        if rng.below(6) == 0 {
            tool_id += 1;
            let todos: Vec<Value> = (0..rng.range(3, 7))
                .map(|ix| {
                    json!({"content": words(rng, 40), "status": if ix < 2 { "completed" } else { "pending" }, "activeForm": words(rng, 30)})
                })
                .collect();
            items.push(json!({"Tool": {
                "id": format!("toolu_{tool_id:06}"),
                "name": "TodoWrite",
                "input": {"todos": todos},
                "result": "Todos have been modified successfully.",
                "is_error": false,
                "nested": false,
            }}));
        }
        let reply = rng.range(900, 2800);
        items.push(json!({"Assistant": {"text": markdown(rng, reply)}}));
        if rng.below(80) == 0 {
            items.push(json!({"Notice": {"kind": "Info", "text": words(rng, 80)}}));
        }
        items.push(json!({"Result": {
            "is_error": false,
            "duration_ms": rng.range(3_000, 90_000),
            "num_turns": rng.range(1, 12),
            "input_tokens": rng.range(20_000, 180_000),
            "output_tokens": rng.range(500, 9_000),
            "cached_tokens": rng.range(10_000, 150_000),
            "at": at + chrono::Duration::minutes(items.len() as i64),
            "model": "claude-opus-5-5",
            "harness": "claude-code",
        }}));
    }
    items
}

fn write_record(record: &SessionRecord, items: Vec<Value>) -> u64 {
    let mut value = serde_json::to_value(record).unwrap();
    value["items"] = Value::Array(items);
    let bytes = serde_json::to_vec_pretty(&value).unwrap();
    let path = store::data_dir()
        .join("sessions")
        .join(format!("{}.json", record.id));
    store::write_atomic(&path, &bytes).unwrap();
    bytes.len() as u64
}

/// Writes the fixture into the current data directory (`dir` holds the
/// projects' folders).
pub fn generate(dir: &Path, spec: &Spec) -> Fixture {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let setup = AgentSetup {
        agent: None,
        effort: None,
        harness: agent_core::HarnessKind::ClaudeCode,
        provider: "claude".into(),
        model: Some("claude-opus-5-5".into()),
        mode: "default".into(),
    };
    let mut projects: Vec<ProjectRecord> = ["Girard", "Website"]
        .iter()
        .map(|name| {
            let path = dir.join(name.to_lowercase());
            std::fs::create_dir_all(&path).unwrap();
            let mut project = ProjectRecord::new((*name).into(), path);
            project.target_branch = Some("main".into());
            project
        })
        .collect();
    let mut bytes_on_disk = 0;
    let mut sessions = 0;
    for project in &mut projects {
        let mut orchestrator = SessionRecord::new(project, setup.clone());
        orchestrator.project_orchestrator = true;
        orchestrator.title = "Orchestrator".into();
        project.orchestrator_session_id = Some(orchestrator.id.clone());
        let items = transcript(&mut rng, 40, false);
        bytes_on_disk += write_record(&orchestrator, items);
        sessions += 1;
    }
    store::save_projects(&projects).unwrap();

    // Sizes, largest first; tickets take sessions from the end.
    let mut sizes = Vec::new();
    sizes.extend(std::iter::repeat_n((1500usize, true), spec.large));
    sizes.extend(std::iter::repeat_n((300usize, false), spec.medium));
    sizes.extend(std::iter::repeat_n((40usize, false), spec.small));

    let stages = [
        (Stage::Todo, 10),
        (Stage::Planning, 5),
        (Stage::InProgress, 8),
        (Stage::CodeReview, 2),
        (Stage::Merge, 2),
        (Stage::Done, 13),
    ];
    let mut ticket_stages: Vec<Stage> = stages
        .iter()
        .flat_map(|(stage, n)| std::iter::repeat_n(*stage, *n))
        .collect();
    while ticket_stages.len() < spec.tickets {
        ticket_stages.extend(stages.iter().map(|(stage, _)| *stage));
    }
    ticket_stages.truncate(spec.tickets);

    let mut large = Vec::new();
    let mut others = Vec::new();
    let base = chrono::Utc::now() - chrono::Duration::days(10);
    for (ix, (items, huge)) in sizes.iter().enumerate() {
        let project = &projects[ix % projects.len()];
        let mut record = SessionRecord::new(project, setup.clone());
        record.title = words(&mut rng, 40);
        record.harness_session_id = Some(uuid::Uuid::new_v4().to_string());
        record.updated_at = base + chrono::Duration::minutes(ix as i64 * 17);
        record.created_at = record.updated_at - chrono::Duration::hours(2);
        // Tickets take sessions from the small end, so the large ones stay
        // free conversations in the sidebar.
        let ticket_stage = (sizes.len() - 1 - ix < ticket_stages.len())
            .then(|| ticket_stages[sizes.len() - 1 - ix])
            .filter(|stage| *stage != Stage::Todo);
        let transcript = transcript(&mut rng, *items, *huge);
        if let Some(stage) = ticket_stage {
            let mut ticket = Ticket::new(
                project,
                record.title.clone(),
                words(&mut rng, 200),
                setup.clone(),
            );
            ticket.stage = stage;
            ticket.prepared = true;
            ticket.initial_sent = true;
            ticket.session_id = record.id.clone();
            if stage == Stage::Planning {
                record.final_plan = Some(format!("## Plan\n\n{}", words(&mut rng, 600)));
            }
            ticket.save().unwrap();
        } else if *huge {
            large.push(record.id.clone());
        } else if others.len() < 10 && *items >= 300 {
            others.push(record.id.clone());
        }
        bytes_on_disk += write_record(&record, transcript);
        sessions += 1;
    }
    // Tickets still in To Do have no session yet.
    for stage in &ticket_stages {
        if *stage == Stage::Todo {
            let mut ticket = Ticket::new(
                &projects[rng.below(projects.len())],
                words(&mut rng, 50),
                words(&mut rng, 200),
                setup.clone(),
            );
            ticket.stage = Stage::Todo;
            ticket.save().unwrap();
        }
    }
    let active = large.first().cloned().expect("a large session");
    let settings = Settings {
        active_session: Some(active.clone()),
        ..Default::default()
    };
    store::save_settings(&settings).unwrap();
    Fixture {
        sessions,
        bytes_on_disk,
        others,
        active,
    }
}
