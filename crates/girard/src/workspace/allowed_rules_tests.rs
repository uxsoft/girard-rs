//! "Always allow" saved for a project or for every project: every session
//! it covers hears of it, it survives in the store, and removing it brings
//! the card back.

use super::qol_tests::{Fixture, add_session};
use crate::session::SessionEvent;
use crate::store;

#[test]
fn saved_rules_reach_the_sessions_they_cover() {
    let mut f = Fixture::new();
    let first = f.session.clone();
    let project = f.project.clone();
    let other = store::ProjectRecord::new("Other".into(), project.path.join("other"));
    let (second, elsewhere) = f.update(|w, window, cx| {
        w.projects.push(other.clone());
        (
            add_session(w, &project, "Second ticket", window, cx),
            add_session(w, &other, "Elsewhere", window, cx),
        )
    });
    let saved = |f: &mut Fixture, s: &gpui_kit::Entity<crate::session::Session>| {
        let mut keys: Vec<String> =
            f.cx.update(|cx| s.read(cx).saved_allowed().iter().cloned().collect());
        keys.sort();
        keys
    };

    // "This project" reaches the project's other sessions, and no others.
    f.update(|_, _, cx| {
        first.update(cx, |_, cx| {
            cx.emit(SessionEvent::AllowAlways {
                key: "Bash:cargo test".into(),
                project: true,
            })
        })
    });
    assert_eq!(saved(&mut f, &second), ["Bash:cargo test"]);
    assert!(saved(&mut f, &elsewhere).is_empty());
    let projects = store::load_projects();
    let on_disk = projects.iter().find(|p| p.id == project.id).unwrap();
    assert!(on_disk.allowed_tools.contains("Bash:cargo test"));

    // "All projects" reaches every session.
    f.update(|_, _, cx| {
        elsewhere.update(cx, |_, cx| {
            cx.emit(SessionEvent::AllowAlways {
                key: "Read".into(),
                project: false,
            })
        })
    });
    assert_eq!(saved(&mut f, &first), ["Bash:cargo test", "Read"]);
    assert_eq!(saved(&mut f, &elsewhere), ["Read"]);
    assert!(store::load_settings().allowed_tools.contains("Read"));

    // A session opened later starts with them.
    let later = f.update(|w, window, cx| add_session(w, &project, "Later", window, cx));
    assert_eq!(saved(&mut f, &later), ["Bash:cargo test", "Read"]);

    // Removing one in settings takes it away everywhere.
    let id = project.id.clone();
    f.update(|w, window, cx| w.remove_allowed(Some(&id), "Bash:cargo test", window, cx));
    assert_eq!(saved(&mut f, &second), ["Read"]);
    f.update(|w, window, cx| w.remove_allowed(None, "Read", window, cx));
    assert!(saved(&mut f, &first).is_empty());
    assert!(store::load_settings().allowed_tools.is_empty());
}

/// A rule that can't be written isn't kept, and one that can't be removed
/// on disk stays in force: memory never claims more than the store.
#[test]
fn unsaved_rule_changes_are_rolled_back() {
    let mut f = Fixture::new();
    let session = f.session.clone();
    let saved = |f: &mut Fixture| -> Vec<String> {
        f.cx.update(|cx| session.read(cx).saved_allowed().iter().cloned().collect())
    };
    let emit = |f: &mut Fixture, key: &str| {
        let (session, key) = (f.session.clone(), key.to_string());
        f.update(|_, _, cx| {
            session.update(cx, |_, cx| {
                cx.emit(SessionEvent::AllowAlways {
                    key,
                    project: false,
                })
            })
        });
    };
    emit(&mut f, "Bash:git status");
    assert_eq!(saved(&mut f), ["Bash:git status"]);

    // `settings.json` turns unreadable, so Girard won't write over it.
    std::fs::write(store::data_dir().join("settings.json"), "{ not json").unwrap();
    store::load_settings();

    emit(&mut f, "Bash:git push --force");
    assert_eq!(saved(&mut f), ["Bash:git status"]);
    assert!(!f.update(|w, _, _| w.global_allowed().contains("Bash:git push --force")));

    f.update(|w, window, cx| w.remove_allowed(None, "Bash:git status", window, cx));
    assert_eq!(saved(&mut f), ["Bash:git status"]);
    assert!(f.update(|w, _, _| w.global_allowed().contains("Bash:git status")));
}
