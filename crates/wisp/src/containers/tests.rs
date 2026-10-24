use std::path::{Path, PathBuf};

use super::*;

fn spec() -> ContainerSpec {
    ContainerSpec {
        agent_id: "dev".into(),
        agent_name: "Dev".into(),
        dockerfile: "FROM alpine\n".into(),
        runtime: ContainerRuntime::Container,
        harness: HarnessKind::ClaudeCode,
        session_id: "s1".into(),
        cwd: PathBuf::from("/data/worktrees/p/t"),
    }
}

#[::core::prelude::v1::test]
fn names_images_by_their_dockerfile() {
    let a = image_tag("dev", "FROM alpine\n");
    assert_eq!(a, image_tag("dev", "FROM alpine\n"));
    assert_ne!(a, image_tag("dev", "FROM debian\n"));
    assert_ne!(a, image_tag("other", "FROM alpine\n"));
    assert!(a.starts_with("localhost/wisp-agent-dev:"));
    assert_eq!(a.rsplit(':').next().unwrap().len(), 16);
    assert_eq!(spec().image(), a);
    assert_eq!(spec().name(), "wisp-s1");
}

#[::core::prelude::v1::test]
fn finds_harness_config_folders() {
    let home = Path::new("/home/u");
    let none = |_: &str| None;
    assert_eq!(
        harness_config_dir(HarnessKind::ClaudeCode, home, none),
        (home.join(".claude"), Some("CLAUDE_CONFIG_DIR"))
    );
    assert_eq!(
        harness_config_dir(HarnessKind::Codex, home, |name| {
            (name == "CODEX_HOME").then(|| "/cfg/codex".to_string())
        }),
        (PathBuf::from("/cfg/codex"), Some("CODEX_HOME"))
    );
    assert_eq!(
        harness_config_dir(HarnessKind::CopilotCli, home, none).0,
        home.join(".copilot")
    );
}

#[::core::prelude::v1::test]
fn mounts_the_session_folder_and_its_main_checkout() {
    let home = Path::new("/home/u");
    let spec = spec();
    let mounts = mounts(
        &spec,
        home,
        Some(Path::new("/repos/p/.git")),
        &home.join(".claude"),
    );
    assert_eq!(mounts[0], Mount::rw(spec.cwd.clone()));
    assert!(mounts.contains(&Mount::rw(PathBuf::from("/repos/p/.git"))));
    assert!(mounts.contains(&Mount::ro(crate::store::runtime_dir())));
    assert!(mounts.contains(&Mount::rw(home.join(".claude"))));
    // A checkout's own git folder is inside its folder already.
    let own = super::mounts(
        &spec,
        home,
        Some(&spec.cwd.join(".git")),
        &home.join(".claude"),
    );
    assert!(!own.iter().any(|m| m.path.ends_with(".git")));
}

#[::core::prelude::v1::test]
fn starts_containers_idle_on_the_host_network() {
    let home = Path::new("/home/u");
    let mounts = [
        Mount::rw(PathBuf::from("/w")),
        Mount::ro(PathBuf::from("/r")),
    ];
    let env = [(
        "CLAUDE_CONFIG_DIR".to_string(),
        "/home/u/.claude".to_string(),
    )];
    let args = run_args(&spec(), home, &mounts, &env);
    let joined = args.join(" ");
    assert!(joined.starts_with("run -d --name wisp-s1 --label dev.uxsoft.wisp.session=s1"));
    for part in [
        "--userns=keep-id",
        "--network=host",
        "--init",
        "-e HOME=/home/u",
        "-v wisp-home-dev:/home/u",
        "-e CLAUDE_CONFIG_DIR=/home/u/.claude",
        "-v /w:/w",
        "-v /r:/r:ro",
        "-w /data/worktrees/p/t",
    ] {
        assert!(joined.contains(part), "{part} in {joined}");
    }
    assert!(joined.ends_with(&format!("--entrypoint sleep {} infinity", spec().image())));
    assert!(!joined.contains("krun"));
    let vm = ContainerSpec {
        runtime: ContainerRuntime::MicroVm,
        ..spec()
    };
    assert!(
        run_args(&vm, home, &mounts, &env)
            .join(" ")
            .contains("--runtime krun")
    );
}

#[::core::prelude::v1::test]
fn container_settings_are_optional_in_agent_configs() {
    let config: ContainerConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(config.runtime, ContainerRuntime::Container);
    let vm: ContainerConfig = serde_json::from_str(r#"{"runtime":"micro_vm"}"#).unwrap();
    assert_eq!(vm.runtime, ContainerRuntime::MicroVm);
}
