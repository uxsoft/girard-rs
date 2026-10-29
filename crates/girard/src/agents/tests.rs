use std::collections::BTreeSet;

use agent_core::HarnessKind;

use super::icons::{IconKind, MAX_PNG_BYTES, PNG_MAGIC};
use super::{
    AgentConfig, AgentSetup, Icon, IconChange, apply, container_skills, create, delete, dir, load,
    slug, store, update, valid_id,
};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="red"/></svg>"#;

fn config(name: &str) -> AgentConfig {
    AgentConfig {
        name: name.into(),
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: "gpt-5".into(),
        effort: Some("high".into()),
        girard_tools: None,
        mcp_servers: Some(BTreeSet::from(["github".to_string()])),
        skills: Some(BTreeSet::new()),
        sandbox: None,
    }
}

#[test]
fn slugs_name_folders() {
    assert_eq!(slug("Code Reviewer"), "code-reviewer");
    assert_eq!(slug("  --Ünïcode!! 2 "), "n-code-2");
    assert_eq!(slug("!!!"), "agent");
    assert!(valid_id("code-reviewer-2"));
    for bad in ["", "-x", "../x", "a/b", "Upper", "a b"] {
        assert!(!valid_id(bad), "{bad}");
    }
}

#[test]
fn config_round_trips_with_missing_lists_meaning_all() {
    let json = r#"{ "name": "Plain", "harness": "codex", "provider": "p", "model": "m" }"#;
    let parsed: AgentConfig = serde_json::from_str(json).unwrap();
    assert_eq!(
        (
            parsed.girard_tools,
            parsed.mcp_servers,
            parsed.skills,
            parsed.effort
        ),
        (None, None, None, None)
    );
    let config = config("Full");
    let text = serde_json::to_string(&config).unwrap();
    assert!(!text.contains("girard_tools"));
    assert!(text.contains(r#""skills":[]"#));
    assert_eq!(serde_json::from_str::<AgentConfig>(&text).unwrap(), config);
}

#[test]
fn creates_updates_and_deletes() {
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().into());
    let svg = Icon::from_bytes(SVG.as_bytes().to_vec()).unwrap();
    assert_eq!(svg.kind, IconKind::Svg);
    let id = create(config("Code Reviewer"), Some(svg)).unwrap();
    assert_eq!(id, "code-reviewer");
    assert!(dir().join("code-reviewer/config.json").is_file());
    assert!(dir().join("code-reviewer/icon.svg").is_file());
    // Names are unique regardless of case; the folder gets a suffix when the
    // slug is taken by another name.
    assert!(create(config(" code reviewer "), None).is_err());
    assert_eq!(
        create(config("Code-Reviewer!"), None).unwrap(),
        "code-reviewer-2"
    );
    assert!(create(config(""), None).is_err());
    assert!(create(config(&"x".repeat(65)), None).is_err());

    let agents = load();
    assert_eq!(agents.len(), 2);
    let first = agents.iter().find(|a| a.id == "code-reviewer").unwrap();
    assert!(first.icon.as_ref().is_some_and(|p| p.is_file()));
    assert_eq!(first.icon_error, None);

    // Renaming keeps the folder; a PNG replaces the SVG.
    let png = Icon::from_bytes(super::icons::render_icon(SVG.as_bytes()).unwrap()).unwrap();
    assert_eq!(png.kind, IconKind::Png);
    update("code-reviewer", config("Reviewer"), IconChange::Set(png)).unwrap();
    assert!(!dir().join("code-reviewer/icon.svg").exists());
    assert!(dir().join("code-reviewer/icon.png").is_file());
    let renamed = load()
        .into_iter()
        .find(|a| a.id == "code-reviewer")
        .unwrap();
    assert_eq!(renamed.name(), "Reviewer");
    assert!(renamed.icon.is_some());
    // Its own name doesn't count as taken.
    update("code-reviewer", config("reviewer"), IconChange::Remove).unwrap();
    assert!(!dir().join("code-reviewer/icon.png").exists());
    assert!(update("code-reviewer", config("Code-Reviewer!"), IconChange::Keep).is_err());

    delete("code-reviewer-2").unwrap();
    assert!(delete("code-reviewer-2").is_err());
    assert!(delete("../x").is_err());
    assert_eq!(load().len(), 1);
}

#[test]
fn flags_broken_configs_and_icons() {
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().into());
    std::fs::create_dir_all(dir().join("broken")).unwrap();
    std::fs::write(dir().join("broken/config.json"), "{ not json").unwrap();
    std::fs::create_dir_all(dir().join("bad-icon")).unwrap();
    store::write_json(&dir().join("bad-icon/config.json"), &config("Bad icon")).unwrap();
    std::fs::write(dir().join("bad-icon/icon.svg"), "not SVG").unwrap();
    // Folders that couldn't be slugs are ignored.
    std::fs::create_dir_all(dir().join("Upper Case")).unwrap();
    let agents = load();
    assert_eq!(agents.len(), 2);
    let broken = agents.iter().find(|a| a.id == "broken").unwrap();
    assert!(
        broken
            .config
            .as_ref()
            .unwrap_err()
            .contains("Invalid config.json")
    );
    assert_eq!(broken.name(), "broken");
    let bad = agents.iter().find(|a| a.id == "bad-icon").unwrap();
    assert!(bad.config.is_ok());
    assert_eq!(bad.icon, None);
    assert!(bad.icon_error.is_some());
}

#[test]
fn validates_icons() {
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().into());
    assert!(Icon::from_bytes(b"not an image".to_vec()).is_err());
    let mut png = super::icons::render_icon(SVG.as_bytes()).unwrap();
    assert!(Icon::from_bytes(png.clone()).is_ok());
    png.truncate(12);
    assert!(Icon::from_bytes(png).is_err());
    let mut huge = PNG_MAGIC.to_vec();
    huge.resize(MAX_PNG_BYTES + 1, 0);
    assert!(Icon::from_bytes(huge.clone()).is_err());
    let file = tmp.path().join("huge.png");
    std::fs::write(&file, huge).unwrap();
    assert!(
        Icon::read(&file)
            .unwrap_err()
            .to_string()
            .contains("limited")
    );
}

#[test]
fn applies_to_setups() {
    let config = config("Coder");
    let mut setup = AgentSetup {
        harness: HarnessKind::ClaudeCode,
        provider: "claude".into(),
        model: Some("opus".into()),
        mode: "plan".into(),
        ..Default::default()
    };
    apply("coder", &config, &mut setup);
    assert_eq!(setup.harness, HarnessKind::Codex);
    assert_eq!(
        setup.mode,
        crate::harnesses::get(HarnessKind::Codex).default_mode()
    );
    assert_eq!(
        (
            setup.provider.as_str(),
            setup.model.as_deref(),
            setup.effort.as_deref()
        ),
        ("chatgpt", Some("gpt-5"), Some("high"))
    );
    assert_eq!(setup.agent.as_deref(), Some("coder"));
    // Same harness: the mode stays.
    setup.mode = "custom".into();
    apply("coder", &config, &mut setup);
    assert_eq!(setup.mode, "custom");
}

#[test]
fn svg_does_not_load_external_or_embedded_images() {
    use super::icons::render_icon;
    let external = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><image href="/etc/passwd" width="64" height="64"/></svg>"#;
    let empty = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>"#;
    assert_eq!(
        render_icon(external.as_bytes()).unwrap(),
        render_icon(empty.as_bytes()).unwrap()
    );
    assert!(render_icon(b"not SVG").is_err());
}

#[test]
fn folder_icons_round_trip() {
    use super::icons::{read_folder_icon, write_folder_icon};
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().join("data"));
    let folder = tmp.path().join("project");
    assert_eq!(read_folder_icon(&folder), (None, None));

    let svg = Icon::from_bytes(SVG.as_bytes().to_vec()).unwrap();
    write_folder_icon(&folder, &IconChange::Set(svg)).unwrap();
    let (preview, error) = read_folder_icon(&folder);
    assert!(preview.is_some_and(|p| p.is_file()));
    assert_eq!(error, None);

    // A PNG replaces the SVG.
    let png = Icon::from_bytes(super::icons::render_icon(SVG.as_bytes()).unwrap()).unwrap();
    write_folder_icon(&folder, &IconChange::Set(png)).unwrap();
    assert!(!folder.join("icon.svg").exists());
    assert!(folder.join("icon.png").is_file());
    assert!(read_folder_icon(&folder).0.is_some());

    write_folder_icon(&folder, &IconChange::Keep).unwrap();
    assert!(folder.join("icon.png").is_file());
    write_folder_icon(&folder, &IconChange::Remove).unwrap();
    assert_eq!(read_folder_icon(&folder), (None, None));

    std::fs::write(folder.join("icon.svg"), "not SVG").unwrap();
    let (preview, error) = read_folder_icon(&folder);
    assert_eq!(preview, None);
    assert!(error.is_some());
}

#[test]
fn containers_mount_the_skills_the_agent_may_use() {
    use crate::containers::{MountKind, SandboxMounts};
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().into());
    crate::skills::save("alpha", "First", "Do A").unwrap();
    crate::skills::save("beta", "Second", "Do B").unwrap();
    let on = SandboxMounts::default();
    assert_eq!(container_skills(None, &on), ["alpha", "beta"]);
    let narrowed = BTreeSet::from(["beta".to_string()]);
    assert_eq!(container_skills(Some(&narrowed), &on), ["beta"]);
    let mut off = SandboxMounts::default();
    off.set(MountKind::Skills, false);
    assert!(container_skills(None, &off).is_empty());
}
