use std::path::Path;

use agent_core::HarnessKind;

use super::*;
use crate::agents::{self, AgentConfig};

const ALPINE: &str = "FROM alpine\n";
const DEBIAN: &str = "FROM debian\n";

fn sandbox(name: &str) -> SandboxConfig {
    SandboxConfig {
        name: name.into(),
        runtime: ContainerRuntime::Container,
        ..Default::default()
    }
}

fn agent(name: &str, sandbox: Option<&str>) -> AgentConfig {
    AgentConfig {
        name: name.into(),
        harness: HarnessKind::ClaudeCode,
        provider: "claude".into(),
        model: "opus".into(),
        effort: None,
        girard_tools: None,
        mcp_servers: None,
        skills: None,
        sandbox: sandbox.map(String::from),
    }
}

#[::core::prelude::v1::test]
fn creates_updates_and_deletes() {
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().into());
    let id = create(sandbox(" Node Tools "), ALPINE).unwrap();
    assert_eq!(id, "node-tools");
    assert_eq!(
        std::fs::read_to_string(dir().join("node-tools/Dockerfile")).unwrap(),
        ALPINE
    );
    assert!(create(sandbox("node tools"), ALPINE).is_err(), "taken name");
    assert!(create(sandbox("Empty"), "  \n").is_err(), "no Dockerfile");
    assert!(create(sandbox(""), ALPINE).is_err());
    assert!(create(sandbox(&"x".repeat(65)), ALPINE).is_err());
    assert!(create(sandbox("Huge"), &"#".repeat(MAX_DOCKERFILE_BYTES + 1)).is_err());
    assert_eq!(
        create(sandbox("Node-Tools!"), ALPINE).unwrap(),
        "node-tools-2"
    );
    assert_eq!(create(sandbox("!!!"), ALPINE).unwrap(), "sandbox");

    // Renaming keeps the folder; its own name doesn't count as taken.
    let mounts = crate::containers::SandboxMounts {
        git_config: false,
        harness: false,
        ..Default::default()
    };
    let vm = SandboxConfig {
        name: "node tools".into(),
        runtime: ContainerRuntime::MicroVm,
        mounts,
    };
    update("node-tools", vm, DEBIAN).unwrap();
    let saved = load().into_iter().find(|s| s.id == "node-tools").unwrap();
    assert_eq!(saved.name(), "node tools");
    assert_eq!(saved.dockerfile.as_deref(), Some(DEBIAN));
    let config = saved.config.unwrap();
    assert_eq!(config.runtime, ContainerRuntime::MicroVm);
    assert_eq!(config.mounts, mounts);
    assert!(update("node-tools", sandbox("Node-Tools!"), ALPINE).is_err());

    delete("node-tools-2").unwrap();
    assert!(delete("node-tools-2").is_err());
    assert!(delete("../x").is_err());
    assert_eq!(load().len(), 2);
}

#[::core::prelude::v1::test]
fn sandboxes_in_use_are_not_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().into());
    let id = create(sandbox("Shared"), ALPINE).unwrap();
    agents::create(agent("Coder", Some(&id)), None).unwrap();
    agents::create(agent("Reviewer", Some(&id)), None).unwrap();
    agents::create(agent("Local", None), None).unwrap();
    assert_eq!(users(&id, &agents::load()), ["Coder", "Reviewer"]);
    let err = delete(&id).unwrap_err().to_string();
    assert!(err.contains("Used by Coder, Reviewer"), "{err}");
    assert!(dir().join(&id).is_dir());
}

#[::core::prelude::v1::test]
fn agents_sharing_a_sandbox_get_its_image_and_containers_of_their_own() {
    let tmp = tempfile::tempdir().unwrap();
    let _dir = store::TestDataDir::new(tmp.path().into());
    let id = create(sandbox("Shared"), ALPINE).unwrap();
    let coder = agents::create(agent("Coder", Some(&id)), None).unwrap();
    let reviewer = agents::create(agent("Reviewer", Some(&id)), None).unwrap();
    agents::create(agent("Local", None), None).unwrap();
    agents::create(agent("Lost", Some("gone")), None).unwrap();
    let (all, sandboxes) = (agents::load(), load());
    let find = |name: &str| all.iter().find(|a| a.name() == name).unwrap();
    let spec = |name: &str, session: &str| {
        agents::container_spec(
            find(name),
            &sandboxes,
            HarnessKind::ClaudeCode,
            session,
            Path::new("/w"),
        )
    };
    assert!(spec("Local", "s0").is_none());
    let a = spec("Coder", "s1").unwrap().unwrap();
    let b = spec("Reviewer", "s2").unwrap().unwrap();
    assert_eq!(
        (a.agent_id.as_str(), b.agent_id.as_str()),
        (coder.as_str(), reviewer.as_str())
    );
    assert_eq!(a.sandbox_name, "Shared");
    assert_eq!(a.image(), b.image());
    assert_ne!(a.name(), b.name());
    // A missing sandbox stops the agent rather than running it unisolated.
    let lost = spec("Lost", "s3").unwrap().unwrap_err();
    assert!(lost.contains("no longer exists"), "{lost}");
}
