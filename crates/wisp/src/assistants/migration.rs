//! Moves app data from before persistent agents became assistants: the
//! registry, checkouts in the default folder, the icon cache and canvas tab
//! scopes. Repository files and keychain entries move when they are next read.

use super::*;

const LEGACY_REGISTRY: &str = "agents.json";
const LEGACY_CHECKOUTS: &str = "agents";
const LEGACY_ICONS: &str = "agent-icons";
const LEGACY_CANVAS_SCOPE: &str = "agent:";

/// What [`migrate_legacy`] changed in the records it was given.
#[derive(Debug, Default, PartialEq)]
pub struct Migrated {
    /// Session records whose folder moved, by index.
    pub sessions: Vec<usize>,
    pub settings: bool,
}

/// Runs before the registry is loaded. Each step is skipped once done, and a
/// failing step is logged and left for the next start.
pub fn migrate_legacy(
    settings: &mut store::Settings,
    records: &mut [store::SessionRecord],
) -> Migrated {
    let data = store::data_dir();
    let mut migrated = Migrated::default();
    let registry = data.join(registry::REGISTRY);
    let legacy = data.join(LEGACY_REGISTRY);
    if !registry.exists()
        && legacy.is_file()
        && let Err(err) = std::fs::rename(&legacy, &registry)
    {
        tracing::error!(
            "Cannot rename {LEGACY_REGISTRY} to {}: {err}",
            registry::REGISTRY
        );
    }
    match read_registry() {
        Ok(registry) => move_checkouts(registry, records, &mut migrated),
        Err(err) => tracing::error!("Cannot move assistant checkouts: {err:#}"),
    }
    let icons = data.join(LEGACY_ICONS);
    if icons.is_dir()
        && let Err(err) = std::fs::remove_dir_all(&icons)
    {
        tracing::warn!("Cannot remove {}: {err}", icons.display());
    }
    let scopes: Vec<String> = settings
        .canvas_tabs
        .keys()
        .filter(|scope| scope.starts_with(LEGACY_CANVAS_SCOPE))
        .cloned()
        .collect();
    for scope in scopes {
        if let Some(tabs) = settings.canvas_tabs.remove(&scope) {
            let id = &scope[LEGACY_CANVAS_SCOPE.len()..];
            settings
                .canvas_tabs
                .entry(format!("assistant:{id}"))
                .or_insert(tabs);
            migrated.settings = true;
        }
    }
    migrated
}

/// Moves registered checkouts from the old default folder to
/// [`checkouts_dir`]. Their harness conversations cannot resume in another
/// folder, so they start new ones; the transcript stays.
fn move_checkouts(
    mut registry: Vec<AssistantRecord>,
    records: &mut [store::SessionRecord],
    migrated: &mut Migrated,
) {
    let old_parent = store::data_dir().join(LEGACY_CHECKOUTS);
    let new_parent = checkouts_dir();
    let mut changed = false;
    for record in registry.iter_mut().filter(|r| !r.removed) {
        let Some(name) = record
            .path
            .strip_prefix(&old_parent)
            .ok()
            .filter(|rest| rest.components().count() == 1)
            .map(Path::to_path_buf)
        else {
            continue;
        };
        let target = new_parent.join(name);
        if target.exists() {
            tracing::warn!(
                "Not moving {}: {} already exists",
                record.path.display(),
                target.display()
            );
            continue;
        }
        if let Err(err) = std::fs::create_dir_all(&new_parent)
            .and_then(|_| std::fs::rename(&record.path, &target))
        {
            tracing::warn!("Cannot move {}: {err}", record.path.display());
            continue;
        }
        if let Some(ix) = records.iter().position(|r| r.id == record.session_id) {
            let session = &mut records[ix];
            if session.cwd == record.path {
                session.cwd = target.clone();
            }
            session.harness_session_id = None;
            migrated.sessions.push(ix);
        }
        record.path = target;
        changed = true;
    }
    if changed && let Err(err) = save_registry(&registry) {
        tracing::error!("Cannot save the moved assistant checkouts: {err:#}");
    }
    // Only succeeds once nothing is left in it.
    let _ = std::fs::remove_dir(&old_parent);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{ProjectRecord, SessionDefaults, SessionRecord, Settings};

    fn session(id: &str, cwd: &Path) -> SessionRecord {
        let project = ProjectRecord::new("A".into(), cwd.to_path_buf());
        let mut r = SessionRecord::new(&project, SessionDefaults::default());
        r.id = id.into();
        r.project_id = None;
        r.assistant_id = Some(format!("{id}-assistant"));
        r.harness_session_id = Some("conversation".into());
        r
    }

    fn record(id: &str, path: PathBuf) -> AssistantRecord {
        AssistantRecord {
            id: format!("{id}-assistant"),
            path,
            session_id: id.into(),
            removed: false,
        }
    }

    #[::core::prelude::v1::test]
    fn moves_registry_checkouts_icons_and_canvas_scopes() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        let _guard = store::TestDataDir::new(data.clone());
        let old = data.join("agents");
        let elsewhere = temp.path().join("elsewhere");
        for dir in [
            old.join("one"),
            old.join("two"),
            elsewhere.clone(),
            data.join("agent-icons"),
        ] {
            std::fs::create_dir_all(&dir).unwrap();
        }
        std::fs::write(old.join("one/assistant.json"), "{}").unwrap();
        // Something already took the second checkout's new place.
        std::fs::create_dir_all(data.join("assistants/two")).unwrap();
        let registry = vec![
            record("s1", old.join("one")),
            record("s2", old.join("two")),
            record("s3", elsewhere.clone()),
        ];
        std::fs::write(
            data.join("agents.json"),
            serde_json::to_vec(&registry).unwrap(),
        )
        .unwrap();
        let mut records = vec![
            session("s1", &old.join("one")),
            session("s2", &old.join("two")),
            session("s3", &elsewhere),
        ];
        let mut settings = Settings::default();
        settings
            .canvas_tabs
            .insert("agent:s1-assistant".into(), Default::default());
        settings
            .canvas_tabs
            .insert("project".into(), Default::default());

        let migrated = migrate_legacy(&mut settings, &mut records);

        assert_eq!(
            migrated,
            Migrated {
                sessions: vec![0],
                settings: true
            }
        );
        assert!(!data.join("agents.json").exists());
        let moved = data.join("assistants/one");
        assert!(moved.join("assistant.json").is_file());
        let saved = read_registry().unwrap();
        assert_eq!(saved[0].path, moved);
        assert_eq!(saved[1].path, old.join("two"));
        assert_eq!(saved[2].path, elsewhere);
        assert_eq!(records[0].cwd, moved);
        assert_eq!(records[0].harness_session_id, None);
        assert_eq!(
            records[1].harness_session_id.as_deref(),
            Some("conversation")
        );
        assert!(old.is_dir(), "the skipped checkout is still there");
        assert!(!data.join("agent-icons").exists());
        let mut scopes: Vec<_> = settings.canvas_tabs.keys().cloned().collect();
        scopes.sort();
        assert_eq!(scopes, ["assistant:s1-assistant", "project"]);

        // A second start finds nothing left to do.
        assert_eq!(
            migrate_legacy(&mut settings, &mut records),
            Migrated::default()
        );
        assert_eq!(read_registry().unwrap()[0].path, moved);
    }

    #[::core::prelude::v1::test]
    fn keeps_a_registry_that_was_already_renamed() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().to_path_buf();
        let _guard = store::TestDataDir::new(data.clone());
        save_registry(&[record("new", data.join("custom"))]).unwrap();
        std::fs::write(data.join("agents.json"), "[]").unwrap();
        migrate_legacy(&mut Settings::default(), &mut []);
        assert_eq!(read_registry().unwrap().len(), 1);
        assert!(data.join("agents.json").exists());
    }
}
