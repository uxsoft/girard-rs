#[test]
fn a_panic_flush_waits_for_the_writer() {
    super::session_writer();
    assert!(super::flush_session_saves_within(
        std::time::Duration::from_secs(30)
    ));
}

#[test]
fn worktree_setup_items_and_hooks_round_trip() {
    let item = ChatItem::WorktreeSetup {
        status: SetupStatus::Failed,
        command: "npm install".into(),
        output: "boom\n".into(),
        exit: Some(2),
        started_at: Utc::now(),
        finished_at: Some(Utc::now()),
    };
    let json = serde_json::to_value(&item).unwrap();
    assert!(matches!(
        serde_json::from_value(json).unwrap(),
        ChatItem::WorktreeSetup {
            status: SetupStatus::Failed,
            exit: Some(2),
            ..
        }
    ));
    // Projects without hooks keep their files as they were.
    let mut project = ProjectRecord::new("P".into(), "/p".into());
    let json = serde_json::to_value(&project).unwrap();
    assert!(json.get("worktree").is_none());
    assert!(
        serde_json::from_value::<ProjectRecord>(json)
            .unwrap()
            .worktree
            .is_empty()
    );
    project.worktree.copy = vec![".env*".into()];
    project.worktree.repo_scripts = true;
    let json = serde_json::to_value(&project).unwrap();
    assert_eq!(
        serde_json::from_value::<ProjectRecord>(json)
            .unwrap()
            .worktree,
        project.worktree
    );
}

#[test]
fn resolves_app_directory() {
    let home = PathBuf::from("/user-home");
    assert_eq!(
        resolve_data_dir(None, Some(home.clone())),
        home.join(".girard")
    );
    assert_eq!(
        resolve_data_dir(None, None),
        std::env::temp_dir().join(".girard")
    );
    let custom = PathBuf::from("custom-data");
    for home in [Some(home), None] {
        assert_eq!(
            resolve_data_dir(Some(custom.clone().into_os_string()), home),
            custom
        );
    }
}

#[test]
fn tests_without_a_data_directory_never_use_the_users() {
    if std::env::var_os("GIRARD_DATA_DIR").is_some() {
        return;
    }
    let user = dirs::home_dir().unwrap().join(".girard");
    assert!(!data_dir().starts_with(&user));
    let from_thread = std::thread::spawn(data_dir).join().unwrap();
    assert!(!from_thread.starts_with(&user));
}

#[test]
fn test_directory_override_is_nested_and_isolates_persistence() {
    let outer = tempfile::tempdir().unwrap();
    let inner = tempfile::tempdir().unwrap();
    let _outer = TestDataDir::new(outer.path().to_path_buf());
    {
        let _inner = TestDataDir::new(inner.path().to_path_buf());
        assert_eq!(data_dir(), inner.path());
        save_settings(&Settings::default()).unwrap();
        assert!(inner.path().join("settings.json").is_file());
        assert!(!outer.path().join("settings.json").exists());
    }
    assert_eq!(data_dir(), outer.path());
}

#[test]
fn sessions_keep_their_setup_fields_on_disk() {
    let mut record = session("/project", None);
    record.setup = AgentSetup {
        agent: None,
        harness: HarnessKind::Codex,
        provider: "chatgpt".into(),
        model: Some("gpt-5".into()),
        effort: Some("low".into()),
        mode: "auto".into(),
    };
    let json = serde_json::to_value(&record).unwrap();
    assert_eq!(json["harness"], "codex");
    assert_eq!(json["provider"], "chatgpt");
    assert_eq!(json["model"], "gpt-5");
    assert_eq!(json["effort"], "low");
    assert_eq!(json["mode"], "auto");
    assert!(json.get("setup").is_none());
    // The Kanban board owns ticket stages; sessions don't save them.
    record.ticket = Some(TicketPhase::Planning);
    let saved = serde_json::to_value(&record).unwrap();
    assert!(saved.get("ticket").is_none() && saved.get("ticket_stage").is_none());
}

#[test]
fn effort_defaults_and_backward_compatible_persistence() {
    let mut record = session("/project", None);
    let mut old = serde_json::to_value(&record).unwrap();
    old.as_object_mut().unwrap().remove("effort");
    assert!(
        serde_json::from_value::<SessionRecord>(old)
            .unwrap()
            .setup
            .effort
            .is_none()
    );
    record.setup.effort = Some("xhigh".into());
    let loaded: SessionRecord =
        serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
    assert_eq!(loaded.setup.effort, record.setup.effort);
    assert!(session("/another", None).setup.effort.is_none());
}

use super::*;

#[test]
fn notice_actions_persist_and_old_notices_have_none() {
    let notice = ChatItem::Notice {
        kind: NoticeKind::Error,
        text: "Request too large".into(),
        action: Some(NoticeAction::Oversized {
            compact: true,
            clear: false,
        }),
    };
    let loaded: ChatItem = serde_json::from_value(serde_json::to_value(&notice).unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(&loaded).unwrap(),
        serde_json::to_value(&notice).unwrap()
    );
    let old: ChatItem = serde_json::from_str(r#"{"Notice":{"kind":"Error","text":"x"}}"#).unwrap();
    assert!(matches!(old, ChatItem::Notice { action: None, .. }));
}

#[test]
fn session_flags_default_off_and_round_trip() {
    let mut record = session("/p", None);
    let json = serde_json::to_value(&record).unwrap();
    // A pending handoff is saved only when set.
    assert!(json.get("handoff_pending").is_none());
    for field in ["flagged", "handoff_pending"] {
        let mut old = json.clone();
        old.as_object_mut().unwrap().remove(field);
        let loaded: SessionRecord = serde_json::from_value(old).unwrap();
        assert!(!loaded.flagged && !loaded.handoff_pending, "{field}");
    }
    record.flagged = true;
    record.handoff_pending = true;
    let loaded: SessionRecord =
        serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
    assert!(loaded.flagged && loaded.handoff_pending);
}

#[test]
fn layout_settings_persist_and_default_to_closed() {
    let legacy: UiState = serde_json::from_str(r#"{"last_model":null}"#).unwrap();
    assert!(!legacy.sidebar_collapsed && !legacy.canvas_open);
    assert_eq!(legacy.sidebar_width, None);
    assert_eq!(legacy.canvas_width, None);
    assert!(legacy.canvas_tabs.is_empty());
    let prefs = AgentSetup {
        agent: None,
        harness: HarnessKind::ClaudeCode,
        provider: "claude".into(),
        model: Some("opus".into()),
        effort: Some("high".into()),
        mode: "default".into(),
    };
    let mut tabs = crate::canvas::CanvasTabs::default();
    tabs.add(crate::canvas::CanvasTool::Browser);
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    assert_eq!(load_settings().last_ticket, None);
    save_settings(&Settings {
        last_ticket: Some(prefs.clone()),
        ..Settings::default()
    })
    .unwrap();
    save_ui_state(&UiState {
        sidebar_collapsed: true,
        sidebar_width: Some(320.),
        canvas_open: true,
        canvas_width: Some(500.),
        canvas_tabs: HashMap::from([("project".to_string(), tabs.clone())]),
        ..UiState::default()
    })
    .unwrap();
    save_command_cache(&HashMap::from([(HarnessKind::ClaudeCode, Vec::new())])).unwrap();
    let loaded = load_settings();
    assert!(loaded.ui.sidebar_collapsed && loaded.ui.canvas_open);
    assert_eq!(loaded.ui.sidebar_width, Some(320.));
    assert_eq!(loaded.last_ticket, Some(prefs));
    assert_eq!(loaded.ui.canvas_width, Some(500.));
    assert_eq!(loaded.ui.canvas_tabs.get("project"), Some(&tabs));
    assert!(loaded.commands.contains_key(&HarnessKind::ClaudeCode));
    let saved = std::fs::read_to_string(temp.path().join("settings.json")).unwrap();
    assert!(!saved.contains("canvas_tabs"), "{saved}");
}

#[test]
fn unreadable_settings_and_projects_are_kept_and_never_saved_over() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    for name in ["settings.json", "projects.json"] {
        std::fs::write(temp.path().join(name), "{ not json").unwrap();
    }
    assert_eq!(load_settings().last_model, None);
    assert!(load_projects().is_empty());
    assert_eq!(load_errors().len(), 2, "{:?}", load_errors());
    for name in ["settings.json", "projects.json"] {
        let bad = temp.path().join(format!("{name}.bad"));
        assert_eq!(std::fs::read_to_string(bad).unwrap(), "{ not json");
    }
    assert!(save_settings(&Settings::default()).is_err());
    assert!(save_projects(&[]).is_err());
    for name in ["settings.json", "projects.json"] {
        let kept = std::fs::read_to_string(temp.path().join(name)).unwrap();
        assert_eq!(kept, "{ not json");
    }
}

fn session(cwd: &str, project_id: Option<&str>) -> SessionRecord {
    let project = ProjectRecord::new("x".into(), cwd.into());
    SessionRecord {
        project_id: project_id.map(str::to_string),
        ..SessionRecord::new(&project, AgentSetup::default())
    }
}

#[test]
fn merge_presentation_is_opt_in_and_round_trips() {
    for (role, presentation) in [
        ("User", ChatPresentation::MergeInstructions),
        ("Assistant", ChatPresentation::MergeReady),
        ("User", ChatPresentation::ProjectIdea),
        (
            "User",
            ChatPresentation::SessionMessage {
                from: "Other ticket".into(),
            },
        ),
    ] {
        let old = serde_json::json!({role: {"text": "Original message <girard_merge_ready/>"}});
        let mut item: ChatItem = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(serde_json::to_value(&item).unwrap(), old);
        let (ChatItem::User {
            presentation: tag, ..
        }
        | ChatItem::Assistant {
            presentation: tag, ..
        }) = &mut item
        else {
            panic!()
        };
        assert_eq!(*tag, None);
        *tag = Some(presentation);
        let saved = serde_json::to_value(&item).unwrap();
        let loaded: ChatItem = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(loaded).unwrap(), saved);
        assert_eq!(saved[role]["text"], old[role]["text"]);
    }
}

#[test]
fn user_attachments_round_trip() {
    let item = ChatItem::User {
        text: "Look".into(),
        presentation: None,
        attachments: vec![
            SavedAttachment::Image(SavedImage {
                path: "/d/images/1.JPG".into(),
                width: 2,
                height: 1,
            }),
            SavedAttachment::File {
                path: "/r/notes.pdf".into(),
            },
        ],
        at: None,
    };
    let saved = serde_json::to_value(&item).unwrap();
    assert_eq!(
        saved["User"]["attachments"],
        serde_json::json!([
            {"kind": "image", "path": "/d/images/1.JPG", "width": 2, "height": 1},
            {"kind": "file", "path": "/r/notes.pdf"},
        ])
    );
    let loaded: ChatItem = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(serde_json::to_value(&loaded).unwrap(), saved);
    let ChatItem::User { attachments, .. } = loaded else {
        unreachable!()
    };
    assert_eq!(
        attachments[0].to_agent(),
        agent_core::Attachment::Image {
            path: "/d/images/1.JPG".into(),
            media_type: "image/jpeg".into(),
        }
    );
    assert_eq!(attachments[1].name(), "notes.pdf");
}

#[test]
fn assigns_sessions_to_projects_by_folder() {
    let existing = ProjectRecord::new("Mine".into(), "/r/a".into());
    let mut projects = vec![existing.clone()];
    let mut sessions = vec![
        session("/r/a", None),
        session("/r/b", None),
        session("/r/b", Some("gone")),
        session("/r/c", Some(&existing.id)),
    ];
    assert_eq!(assign_projects(&mut projects, &mut sessions), [0, 1, 2]);
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[1].name, "b");
    assert_eq!(sessions[0].project_id.as_ref(), Some(&existing.id));
    assert_eq!(sessions[1].project_id, sessions[2].project_id);
    assert_eq!(sessions[1].project_id.as_ref(), Some(&projects[1].id));
    // Already assigned sessions keep their project even if folders differ.
    assert_eq!(sessions[3].project_id.as_ref(), Some(&existing.id));
    assert!(assign_projects(&mut projects, &mut sessions).is_empty());
}

#[test]
fn automation_sessions_keep_their_project_or_none() {
    let mut projects = Vec::new();
    let mut private = session("/data/automations/a", None);
    private.role = crate::store::SessionRole::Automation("a".into());
    let mut orphaned = session("/r/b", Some("gone"));
    orphaned.role = crate::store::SessionRole::Automation("b".into());
    let mut sessions = vec![private, orphaned];
    assert!(assign_projects(&mut projects, &mut sessions).is_empty());
    assert!(projects.is_empty());
    assert_eq!(sessions[0].project_id, None);
}

#[test]
fn orphaned_reviewers_make_no_project() {
    let mut projects = Vec::new();
    let mut reviewer = session("/data/worktrees/p/t", Some("gone"));
    reviewer.role = crate::store::SessionRole::Reviewer {
        ticket: "t".into(),
        done: false,
    };
    let mut sessions = vec![reviewer];
    assert!(assign_projects(&mut projects, &mut sessions).is_empty());
    assert!(projects.is_empty());
    assert_eq!(sessions[0].project_id.as_deref(), Some("gone"));
}

#[test]
fn background_saves_keep_order_and_never_outlive_a_delete() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    let mut record = session("/project", None);
    for n in 0..20 {
        record.title = format!("title {n}");
        save_session_in_background(record.clone());
    }
    // Reading flushes what is queued: the last save wins.
    let loaded = load_sessions();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].title, "title 19");

    save_session_in_background(record.clone());
    delete_session(&record.id).unwrap();
    assert!(load_sessions().is_empty());
    // Deleting what isn't there is fine.
    delete_session(&record.id).unwrap();
}

#[test]
fn an_older_record_s_conversation_is_its_harness_session() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    let mut record = session("/project", None);
    record.setup.harness = HarnessKind::Codex;
    record.harness_session_id = Some("t1".into());
    save_session(&record).unwrap();
    assert_eq!(
        conversations_of(&record.id),
        vec![(HarnessKind::Codex, "t1".to_string())]
    );
    record.conversations = vec![(HarnessKind::ClaudeCode, "c1".into())];
    save_session(&record).unwrap();
    assert_eq!(record.all_conversations(), record.conversations);
    assert_eq!(conversations_of(&record.id), record.conversations);
}

#[test]
fn copilot_tally_counts_only_copilot_turns_since() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    let since = Utc::now() - chrono::Duration::days(1);
    let turn = |at: Option<DateTime<Utc>>| ChatItem::Result {
        is_error: false,
        duration_ms: 1,
        num_turns: 1,
        input_tokens: 100,
        output_tokens: 7,
        cached_tokens: 40,
        at,
        model: None,
        harness: None,
        timing: None,
        files: Vec::new(),
    };
    let mut copilot = session("/project", None);
    copilot.setup.provider = providers::COPILOT_ID.into();
    copilot.setup.harness = HarnessKind::CopilotCli;
    copilot.setup.model = Some("gpt-x".into());
    copilot.items = crate::transcript::Transcript::from(vec![
        ChatItem::Assistant {
            text: "hi".into(),
            presentation: None,
        },
        turn(Some(Utc::now())),
        turn(Some(since - chrono::Duration::days(1))),
        turn(None),
        // A turn on a model picked later counts under it.
        ChatItem::Result {
            is_error: false,
            duration_ms: 1,
            num_turns: 1,
            input_tokens: 10,
            output_tokens: 1,
            cached_tokens: 0,
            at: Some(Utc::now()),
            model: Some("gpt-y".into()),
            harness: Some(HarnessKind::CopilotCli),
            timing: None,
            files: Vec::new(),
        },
    ]);
    let mut other = copilot.clone();
    other.id = uuid::Uuid::new_v4().to_string();
    other.setup.harness = HarnessKind::ClaudeCode;
    save_session(&copilot).unwrap();
    save_session(&other).unwrap();

    let tally = copilot_tally(since);
    assert_eq!(tally.0.len(), 2);
    let count = &tally.0["gpt-x"];
    assert_eq!((count.input, count.output, count.cache_read), (60, 7, 40));
    assert_eq!(tally.0["gpt-y"].input, 10);
    // From the meta files above; the same from the transcripts.
    std::fs::remove_dir_all(sessions_dir().join("meta")).unwrap();
    assert_eq!(copilot_tally(since), tally);
}

#[test]
fn usage_fields_default_and_round_trip() {
    let mut record = session("/p", None);
    let json = serde_json::to_value(&record).unwrap();
    assert!(json.get("usage").is_none() && json.get("conversations").is_none());
    let loaded: SessionRecord = serde_json::from_value(json).unwrap();
    assert!(loaded.usage.is_none() && loaded.conversations.is_empty());

    record.conversations = vec![(HarnessKind::Codex, "t1".into())];
    let mut usage = crate::token_usage::UsageTotal {
        turns: 2,
        unreported_turns: 1,
        ..Default::default()
    };
    usage.models.add(
        "gpt-x",
        providers::api_cost::TokenCount {
            input: 5,
            ..Default::default()
        },
    );
    record.usage = Some(usage);
    record.items = crate::transcript::Transcript::from(vec![ChatItem::Result {
        is_error: false,
        duration_ms: 1,
        num_turns: 1,
        input_tokens: 5,
        output_tokens: 1,
        cached_tokens: 0,
        at: None,
        model: Some("gpt-x".into()),
        harness: Some(HarnessKind::Codex),
        timing: None,
        files: Vec::new(),
    }]);
    let loaded: SessionRecord =
        serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
    assert_eq!(loaded.usage, record.usage);
    assert_eq!(loaded.conversations, record.conversations);
    assert!(matches!(
        &loaded.items[0],
        ChatItem::Result { model: Some(m), harness: Some(HarnessKind::Codex), .. } if m == "gpt-x"
    ));
    let old: ChatItem = serde_json::from_str(
        r#"{"Result":{"is_error":false,"duration_ms":1,"num_turns":1,"input_tokens":1,"output_tokens":1}}"#,
    )
    .unwrap();
    assert!(matches!(
        old,
        ChatItem::Result {
            model: None,
            harness: None,
            ..
        }
    ));
}

fn items_bytes(id: &str) -> Vec<u8> {
    #[derive(Deserialize)]
    struct Stored<'a> {
        #[serde(borrow)]
        items: &'a serde_json::value::RawValue,
    }
    let bytes = std::fs::read(session_path(id)).unwrap();
    serde_json::from_slice::<Stored>(&bytes)
        .unwrap()
        .items
        .get()
        .as_bytes()
        .to_vec()
}

fn talk() -> Vec<ChatItem> {
    vec![
        ChatItem::User {
            text: "Plan it".into(),
            presentation: None,
            attachments: Vec::new(),
            at: None,
        },
        ChatItem::Assistant {
            text: "Here it is.".into(),
            presentation: None,
        },
        ChatItem::Question {
            request_id: "q".into(),
            input: Value::Null,
            answers: Vec::new(),
            decision: Decision::Pending,
        },
    ]
}

#[test]
fn sessions_load_from_meta_files_without_their_transcripts() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    let mut kept = session("/p", None);
    kept.items = crate::transcript::Transcript::from(talk());
    let mut other = kept.clone();
    other.id = uuid::Uuid::new_v4().to_string();
    save_session(&kept).unwrap();
    save_session(&other).unwrap();
    assert!(
        sessions_dir()
            .join("meta")
            .join(format!("{}.json", kept.id))
            .is_file()
    );

    let (records, stats) = load_sessions_measured(Load::Only(Some(&kept.id)));
    assert_eq!(records.len(), 2, "meta files aren't sessions");
    assert_eq!((stats.full_parses, stats.meta_hits), (1, 1));
    let loaded = records.iter().find(|r| r.id == kept.id).unwrap();
    assert!(loaded.items.is_loaded());
    let unloaded = records.iter().find(|r| r.id == other.id).unwrap();
    assert!(!unloaded.items.is_loaded());
    assert_eq!(unloaded.items.item_count(), 3);
    // The question can't be answered after a restart, as when loaded.
    assert_eq!(unloaded.items.flags(), loaded.items.flags());
    assert!(!unloaded.items.flags().pending_question);
    assert!(unloaded.items.flags().last_turn_question_open);
    assert_eq!(unloaded.items.last_request(), Some("Plan it"));
    assert!(unloaded.started());
}

#[test]
fn header_only_saves_keep_the_stored_transcript() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    let mut record = session("/p", None);
    record.items = crate::transcript::Transcript::from(talk());
    save_session(&record).unwrap();
    let before = items_bytes(&record.id);

    let (mut records, _) = load_sessions_measured(Load::Only(None));
    let mut unloaded = records.pop().unwrap();
    assert!(!unloaded.items.is_loaded());
    unloaded.title = "Renamed".into();
    save_session(&unloaded).unwrap();
    assert_eq!(items_bytes(&record.id), before);

    let (records, stats) = load_sessions_measured(Load::Only(None));
    assert_eq!(stats.meta_hits, 1, "the save rewrote the meta file too");
    assert_eq!(records[0].title, "Renamed");
    let full = load_sessions();
    assert_eq!(full[0].title, "Renamed");
    assert_eq!(full[0].items.len(), 3);
    assert_eq!(read_transcript(&session_path(&record.id)).unwrap().len(), 3);

    // Without its file, a header-only save writes nothing rather than
    // an empty transcript.
    std::fs::remove_file(session_path(&record.id)).unwrap();
    assert!(save_session(&unloaded).is_err());
    assert!(!session_path(&record.id).exists());
}

#[test]
fn changed_session_files_are_read_again() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    let mut record = session("/p", None);
    record.items = crate::transcript::Transcript::from(talk());
    save_session(&record).unwrap();
    // Another version of Girard writes the file, leaving the meta file.
    record.items.push(ChatItem::User {
        text: "Newer".into(),
        presentation: None,
        attachments: Vec::new(),
        at: None,
    });
    write_atomic(
        &session_path(&record.id),
        &serde_json::to_vec_pretty(&record).unwrap(),
    )
    .unwrap();
    let (records, stats) = load_sessions_measured(Load::Only(None));
    assert_eq!((stats.full_parses, stats.meta_hits), (1, 0));
    assert_eq!(records[0].items.item_count(), 4);
    assert_eq!(records[0].items.last_request(), Some("Newer"));
    flush_session_saves();
    let (_, stats) = load_sessions_measured(Load::Only(None));
    assert_eq!(stats.meta_hits, 1, "the meta file was written again");
}

#[test]
fn deleting_a_session_deletes_its_meta_file() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    let record = session("/p", None);
    save_session(&record).unwrap();
    let meta = sessions_dir()
        .join("meta")
        .join(format!("{}.json", record.id));
    assert!(meta.is_file());
    delete_session(&record.id).unwrap();
    assert!(!meta.exists());
    // One left behind by a file removed otherwise goes on the next load.
    save_session(&record).unwrap();
    std::fs::remove_file(session_path(&record.id)).unwrap();
    load_sessions();
    assert!(!meta.exists());
}

#[test]
fn concurrent_saves_of_one_file_all_succeed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("ticket.json");
    std::thread::scope(|scope| {
        for n in 0..8 {
            let path = &path;
            scope.spawn(move || {
                for _ in 0..20 {
                    write_json(path, &serde_json::json!({ "n": n })).unwrap();
                }
            });
        }
    });
    let saved: Value = read_json(&path).unwrap();
    assert!(saved["n"].is_number());
    let names: Vec<_> = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["ticket.json"], "no temporary files are left");
}

#[test]
fn session_roles_read_and_write_the_fields_older_files_have() {
    let cases = [
        (serde_json::json!({}), SessionRole::Chat),
        (
            serde_json::json!({"project_orchestrator": true}),
            SessionRole::Orchestrator,
        ),
        (
            serde_json::json!({"review_of": "t", "review_done": true}),
            SessionRole::Reviewer {
                ticket: "t".into(),
                done: true,
            },
        ),
        (
            serde_json::json!({"automation_id": "a"}),
            SessionRole::Automation("a".into()),
        ),
        (
            serde_json::json!({"skills_sync": true}),
            SessionRole::SkillsSync,
        ),
    ];
    let project = ProjectRecord::new("p".into(), PathBuf::from("/tmp/p"));
    for (fields, role) in cases {
        let mut saved =
            serde_json::to_value(SessionRecord::new(&project, AgentSetup::default())).unwrap();
        for key in [
            "project_orchestrator",
            "review_of",
            "review_done",
            "automation_id",
            "skills_sync",
        ] {
            saved.as_object_mut().unwrap().remove(key);
        }
        saved
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let record: SessionRecord = serde_json::from_value(saved).unwrap();
        assert_eq!(record.role, role);
        let again: SessionRecord =
            serde_json::from_value(serde_json::to_value(&record).unwrap()).unwrap();
        assert_eq!(again.role, role);
    }
}

#[test]
fn window_state_and_commands_come_from_older_settings_files() {
    let temp = tempfile::tempdir().unwrap();
    let _data = TestDataDir::new(temp.path().to_path_buf());
    std::fs::write(
        temp.path().join("settings.json"),
        r#"{"last_model": "opus", "active_session": "s", "sidebar_width": 320,
            "recent_targets": ["a"], "commands": {"claude-code": []}}"#,
    )
    .unwrap();
    let loaded = load_settings();
    assert_eq!(loaded.last_model.as_deref(), Some("opus"));
    assert_eq!(loaded.ui.active_session.as_deref(), Some("s"));
    assert_eq!(loaded.ui.sidebar_width, Some(320.));
    assert_eq!(loaded.ui.recent_targets, ["a"]);
    assert!(loaded.commands.contains_key(&HarnessKind::ClaudeCode));
    // Saved in their own files, so saving the preferences loses nothing.
    save_settings(&loaded).unwrap();
    let again = load_settings();
    assert_eq!(again.ui.active_session.as_deref(), Some("s"));
    assert!(again.commands.contains_key(&HarnessKind::ClaudeCode));
}

#[test]
fn saved_always_allow_rules_are_optional_and_round_trip() {
    let old = r#"{"id":"p","name":"P","path":"/p","created_at":"2026-01-01T00:00:00Z"}"#;
    let mut project: super::ProjectRecord = serde_json::from_str(old).unwrap();
    assert!(project.allowed_tools.is_empty());
    assert!(
        !serde_json::to_string(&project)
            .unwrap()
            .contains("allowed_tools")
    );
    project.allowed_tools.insert("Bash:cargo test".into());
    let back: super::ProjectRecord =
        serde_json::from_str(&serde_json::to_string(&project).unwrap()).unwrap();
    assert_eq!(back.allowed_tools, project.allowed_tools);

    let settings: super::Settings = serde_json::from_str(r#"{"last_model":null}"#).unwrap();
    assert!(settings.allowed_tools.is_empty());
}
