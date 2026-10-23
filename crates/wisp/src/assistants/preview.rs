use super::*;

/// Isolated local fixture for opt-in native rendering checks.
#[cfg(test)]
pub(crate) fn seed_preview(data: &Path) -> Result<()> {
    std::fs::create_dir_all(data)?;
    let remote = data.join("remote.git");
    let checkout = data.join("checkout");
    if !remote.exists() {
        git(
            data,
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                remote.to_str().context("UTF-8 fixture path")?,
            ],
        )?;
    }
    if !checkout.exists() {
        git(
            data,
            &[
                "clone",
                remote.to_str().context("UTF-8 fixture path")?,
                checkout.to_str().context("UTF-8 fixture path")?,
            ],
        )?;
    }
    git(&checkout, &["config", "user.name", "Wisp UI Test"])?;
    git(&checkout, &["config", "user.email", "ui@example.invalid"])?;
    let config = AssistantConfig {
        name: "Archivist".into(),
        harness: HarnessKind::ClaudeCode,
        provider: None,
        model: None,
        mode: None,
        skills: Some(["research".to_string()].into()),
    };
    crate::skills::save(
        "research",
        "Check primary sources and dates",
        "Record useful findings in memory.",
    )?;
    crate::skills::save(
        "release-notes",
        "Write release notes from merged work",
        "Do it.",
    )?;
    initialize_files(&checkout, &config)?;
    store::write_atomic(
        &checkout.join("assistant.json"),
        &serde_json::to_vec_pretty(&config)?,
    )?;
    store::write_atomic(
        &checkout.join("memory/index.md"),
        b"# Memory index\n\nKeep preferences in preferences.md.\n",
    )?;
    synchronize(&checkout)?;
    let project = store::ProjectRecord::new(config.name.clone(), checkout.clone());
    let mut session = store::SessionRecord::new(
        &project,
        store::AgentSetup {
            agent: None,
            effort: None,
            harness: config.harness,
            provider: providers::COPILOT_ID.into(),
            model: None,
            mode: crate::harnesses::get(config.harness).default_mode(),
        },
    );
    session.id = "preview-session".into();
    session.title = config.name;
    session.project_id = None;
    session.assistant_id = Some("preview-assistant".into());
    session.items = crate::transcript::Transcript::from(vec![
        store::ChatItem::User {
            presentation: None,
            text: "Remember that I prefer Rust and concise answers.".into(),
            attachments: Vec::new(),
        },
        store::ChatItem::Assistant {
            presentation: None,
            text: "I’ll keep those preferences in my repository memory.".into(),
        },
    ]);
    store::save_session(&session)?;
    save_registry(&[AssistantRecord {
        id: "preview-assistant".into(),
        path: checkout,
        session_id: session.id.clone(),
        removed: false,
    }])?;
    let mut settings = store::Settings::default();
    settings.active_session = Some(session.id);
    store::save_settings(&settings)?;
    Ok(())
}
