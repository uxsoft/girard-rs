use std::path::{Path, PathBuf};

use agent_core::HarnessKind;

use super::{ARCHIVE, BACKUP, Migrated, REGISTRY, migrate};
use crate::agents;
use crate::store::{self, AgentSetup, ProjectRecord, SessionRecord, Settings};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="red"/></svg>"#;

struct Data {
    _temp: tempfile::TempDir,
    _guard: store::TestDataDir,
    root: PathBuf,
}

impl Data {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let guard = store::TestDataDir::new(root.join("data"));
        Self {
            _temp: temp,
            _guard: guard,
            root,
        }
    }

    /// A checkout with `assistant.json` (and an icon), registered as `id`.
    fn checkout(&self, name: &str, config: &str) -> PathBuf {
        let path = self.root.join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("assistant.json"), config).unwrap();
        std::fs::write(path.join("icon.svg"), SVG).unwrap();
        path
    }

    fn register(&self, assistants: &[(&str, &Path, &str, bool)]) {
        let records: Vec<_> = assistants
            .iter()
            .map(|(id, path, session, removed)| {
                serde_json::json!({
                    "id": id, "path": path, "session_id": session, "removed": removed
                })
            })
            .collect();
        let file = store::data_dir().join(REGISTRY);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, serde_json::to_vec(&records).unwrap()).unwrap();
    }
}

/// A saved assistant chat, as older versions left it.
fn chat(id: &str, cwd: &Path, assistant: &str, harness: HarnessKind) -> SessionRecord {
    let project = ProjectRecord::new("x".into(), cwd.to_path_buf());
    let mut record = SessionRecord::new(
        &project,
        AgentSetup {
            harness,
            provider: "claude".into(),
            model: Some("opus".into()),
            effort: Some("high".into()),
            ..AgentSetup::default()
        },
    );
    record.id = id.into();
    record.project_id = None;
    record.title = "Helper".into();
    record.harness_session_id = Some("conversation".into());
    let mut json = serde_json::to_value(&record).unwrap();
    json["assistant_id"] = assistant.into();
    let record: SessionRecord = serde_json::from_value(json).unwrap();
    store::save_session(&record).unwrap();
    record
}

#[test]
fn converts_an_assistant_into_a_project_with_an_agent() {
    let data = Data::new();
    let path = data.checkout(
        "helper",
        r#"{"name":"Helper","harness":"claude-code","provider":"claude","model":"opus","skills":["triage"]}"#,
    );
    data.register(&[("a1", &path, "s1", false)]);
    let mut records = vec![chat("s1", &path, "a1", HarnessKind::ClaudeCode)];
    let mut projects = Vec::new();
    let mut settings = Settings::default();
    settings
        .canvas_tabs
        .insert("assistant:a1".into(), Default::default());
    let profile = crate::canvas::browser::profile_dir("assistant:a1");
    std::fs::create_dir_all(&profile).unwrap();

    let migrated = migrate(&mut settings, &mut projects, &mut records);

    assert_eq!(
        migrated,
        Migrated {
            sessions: vec!["s1".into()],
            projects: true,
            settings: true,
        }
    );
    assert_eq!(projects.len(), 1);
    let project = &projects[0];
    assert_eq!(project.name, "Helper");
    assert_eq!(project.path, path);
    assert_eq!(project.orchestrator_session_id.as_deref(), Some("s1"));
    let session = &records[0];
    assert_eq!(session.project_id.as_deref(), Some(project.id.as_str()));
    assert!(session.project_orchestrator);
    assert_eq!(session.legacy_assistant_id, None);
    assert_eq!(session.harness_session_id.as_deref(), Some("conversation"));

    let agents = agents::load();
    assert_eq!(agents.len(), 1);
    let agent = &agents[0];
    let config = agent.config.as_ref().unwrap();
    assert_eq!(config.name, "Helper");
    assert_eq!(config.harness, HarnessKind::ClaudeCode);
    assert_eq!(config.model, "opus");
    assert_eq!(config.effort.as_deref(), Some("high"));
    assert_eq!(config.skills, Some(["triage".to_string()].into()));
    assert!(agent.icon.is_some());
    assert_eq!(session.setup.agent.as_deref(), Some(agent.id.as_str()));

    assert!(settings.canvas_tabs.contains_key(&project.id));
    assert!(!settings.canvas_tabs.contains_key("assistant:a1"));
    assert!(!profile.exists());
    assert!(crate::canvas::browser::profile_dir(&project.id).is_dir());

    // The registry is kept as a backup, and a second start does nothing.
    let data_dir = store::data_dir();
    assert!(!data_dir.join(REGISTRY).exists());
    assert!(data_dir.join(BACKUP).is_file());
    assert_eq!(
        migrate(&mut settings, &mut projects, &mut records),
        Migrated::default()
    );
    assert_eq!(agents::load().len(), 1);
}

#[test]
fn numbers_taken_names_and_attaches_only_matching_harnesses() {
    let data = Data::new();
    let existing = agents::AgentConfig {
        name: "Helper".into(),
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: "gpt-5".into(),
        effort: None,
        wisp_tools: None,
        mcp_servers: None,
        skills: None,
        container: None,
    };
    agents::create(existing, None).unwrap();
    // The chat moved to Codex after assistant.json named Claude Code.
    let path = data.checkout("helper", r#"{"name":"Helper","harness":"claude-code"}"#);
    data.register(&[("a1", &path, "s1", false)]);
    let mut records = vec![chat("s1", &path, "a1", HarnessKind::Codex)];
    let mut projects = Vec::new();

    migrate(&mut Settings::default(), &mut projects, &mut records);

    let created = agents::load()
        .into_iter()
        .find(|a| a.name() == "Helper 2")
        .expect("an agent with a free name");
    let config = created.config.unwrap();
    assert_eq!(config.harness, HarnessKind::ClaudeCode);
    // assistant.json has no model, so the chat's is used.
    assert_eq!(config.model, "opus");
    assert_eq!(records[0].setup.agent, None);
    assert!(records[0].project_orchestrator);
}

#[test]
fn archives_chats_of_removed_assistants() {
    let data = Data::new();
    let kept = data.checkout("kept", r#"{"name":"Kept"}"#);
    let gone = data.checkout("gone", r#"{"name":"Gone"}"#);
    data.register(&[("a1", &kept, "s1", false), ("a2", &gone, "s2", true)]);
    let mut records = vec![
        chat("s1", &kept, "a1", HarnessKind::ClaudeCode),
        chat("s2", &gone, "a2", HarnessKind::ClaudeCode),
        // An assistant missing from the registry altogether.
        chat("s3", &gone, "a3", HarnessKind::ClaudeCode),
    ];
    let mut projects = Vec::new();

    let migrated = migrate(&mut Settings::default(), &mut projects, &mut records);

    assert_eq!(migrated.sessions, ["s1"]);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].id, "s1");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].path, kept);
    let archive = store::data_dir().join(ARCHIVE);
    assert!(archive.join("s2.json").is_file());
    assert!(archive.join("s3.json").is_file());
    assert!(!store::data_dir().join("sessions/s2.json").exists());
    assert_eq!(agents::load().len(), 1);
}

#[test]
fn keeps_an_existing_orchestrator() {
    let data = Data::new();
    let path = data.checkout("helper", r#"{"name":"Helper","model":"opus"}"#);
    data.register(&[("a1", &path, "s1", false)]);
    let mut project = ProjectRecord::new("Mine".into(), path.clone());
    let mut orchestrator = SessionRecord::new(&project, AgentSetup::default());
    orchestrator.project_orchestrator = true;
    project.orchestrator_session_id = Some(orchestrator.id.clone());
    let orchestrator_id = orchestrator.id.clone();
    let mut records = vec![
        orchestrator,
        chat("s1", &path, "a1", HarnessKind::ClaudeCode),
    ];
    let mut projects = vec![project];

    migrate(&mut Settings::default(), &mut projects, &mut records);

    assert_eq!(projects.len(), 1);
    assert_eq!(
        projects[0].orchestrator_session_id.as_deref(),
        Some(orchestrator_id.as_str())
    );
    assert_eq!(records.len(), 1);
    assert!(store::data_dir().join(ARCHIVE).join("s1.json").is_file());
}

#[test]
fn recovers_a_missing_chat() {
    let data = Data::new();
    let path = data.checkout("helper", "broken");
    data.register(&[("a1", &path, "s1", false)]);
    let mut records = Vec::new();
    let mut projects = Vec::new();

    let migrated = migrate(&mut Settings::default(), &mut projects, &mut records);

    assert_eq!(migrated.sessions, ["s1"]);
    assert_eq!(projects[0].name, "helper");
    assert_eq!(records[0].id, "s1");
    assert!(records[0].project_orchestrator);
    assert!(agents::load().is_empty());
}

#[test]
fn leaves_an_unreadable_registry_for_later() {
    let _data = Data::new();
    let file = store::data_dir().join(REGISTRY);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "not json").unwrap();
    let migrated = migrate(&mut Settings::default(), &mut Vec::new(), &mut Vec::new());
    assert_eq!(migrated, Migrated::default());
    assert!(file.exists());
}
