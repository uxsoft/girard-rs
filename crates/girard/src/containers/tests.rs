use std::path::{Path, PathBuf};

use super::*;

fn spec() -> ContainerSpec {
    ContainerSpec {
        agent_id: "dev".into(),
        sandbox_id: "node".into(),
        sandbox_name: "Node".into(),
        dockerfile: "FROM alpine\n".into(),
        runtime: ContainerRuntime::Container,
        harness: HarnessKind::ClaudeCode,
        session_id: "s1".into(),
        cwd: PathBuf::from("/data/worktrees/p/t"),
        mounts: SandboxMounts::default(),
        skills: Vec::new(),
    }
}

#[::core::prelude::v1::test]
fn names_images_by_their_dockerfile() {
    let a = image_tag("node", "FROM alpine\n");
    assert_eq!(a, image_tag("node", "FROM alpine\n"));
    assert_ne!(a, image_tag("node", "FROM debian\n"));
    assert_ne!(a, image_tag("other", "FROM alpine\n"));
    assert!(a.starts_with("localhost/girard-sandbox-node:"));
    assert_eq!(a.rsplit(':').next().unwrap().len(), 16);
    assert_eq!(spec().image(), a);
    assert_eq!(spec().name(), "girard-s1");
}

#[::core::prelude::v1::test]
fn agents_share_a_sandbox_image_but_not_containers_or_homes() {
    let other = ContainerSpec {
        agent_id: "reviewer".into(),
        session_id: "s2".into(),
        ..spec()
    };
    assert_eq!(other.image(), spec().image());
    assert_ne!(other.name(), spec().name());
    let home = Path::new("/home/u");
    let joined = run_args(&other, home, &[], &[]).join(" ");
    assert!(
        joined.contains("-v girard-home-reviewer:/home/u"),
        "{joined}"
    );
    assert!(joined.contains("--label dev.uxsoft.girard.agent=reviewer"));
    assert!(joined.contains("--label dev.uxsoft.girard.sandbox=node"));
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
        Some(&home.join(".claude")),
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
        Some(&home.join(".claude")),
    );
    assert!(!own.iter().any(|m| m.path.ends_with(".git")));
}

#[::core::prelude::v1::test]
fn leaves_out_mounts_the_sandbox_switched_off() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    std::fs::write(home.join(".gitconfig"), "[user]\n").unwrap();
    let all = mounts(
        &spec(),
        home,
        Some(Path::new("/repos/p/.git")),
        Some(&home.join(".claude")),
    );
    assert!(all.contains(&Mount::ro(home.join(".gitconfig"))));
    assert!(all.contains(&Mount::ro(crate::store::images_dir())));
    assert!(all.contains(&Mount::ro(crate::kanban::attachments::files_dir())));
    let mut off = SandboxMounts::default();
    for kind in [
        MountKind::Git,
        MountKind::GitConfig,
        MountKind::Images,
        MountKind::Skills,
        MountKind::Harness,
        MountKind::GhAuth,
    ] {
        off.set(kind, false);
    }
    let spec = ContainerSpec {
        mounts: off,
        ..spec()
    };
    let some = mounts(
        &spec,
        home,
        Some(Path::new("/repos/p/.git")),
        Some(&home.join(".claude")),
    );
    assert_eq!(
        some,
        [
            Mount::rw(spec.cwd.clone()),
            Mount::ro(crate::store::runtime_dir())
        ]
    );
    assert_eq!(
        spec.mounts.summary(),
        "Sees the session's folder, Girard's runtime files and a home volume of its own, on \
         this computer's network."
    );
}

#[::core::prelude::v1::test]
fn mounts_each_skill_read_only_unless_switched_off() {
    let temp = tempfile::tempdir().unwrap();
    let _dir = crate::store::TestDataDir::new(temp.path().into());
    crate::skills::save("alpha", "First", "Do A").unwrap();
    crate::skills::save("beta", "Second", "Do B").unwrap();
    let home = temp.path().join("home");
    let skills = ContainerSpec {
        // A skill deleted since the spec was made isn't mounted.
        skills: vec!["alpha".into(), "beta".into(), "gone".into()],
        ..spec()
    };
    let all = mounts(&skills, &home, None, None);
    let dir = crate::skills::dir();
    assert!(all.contains(&Mount::ro(dir.join("alpha"))));
    assert!(all.contains(&Mount::ro(dir.join("beta"))));
    assert!(
        !all.iter()
            .any(|m| m.path == dir || m.path == dir.join("gone"))
    );
    // Saving a skill doesn't restart a running container.
    assert_eq!(skills.fingerprint(), spec().fingerprint());
    let mut off = SandboxMounts::default();
    off.set(MountKind::Skills, false);
    let off = ContainerSpec {
        mounts: off,
        ..skills
    };
    assert!(
        !mounts(&off, &home, None, None)
            .iter()
            .any(|m| m.path.starts_with(&dir))
    );
    assert_ne!(off.fingerprint(), spec().fingerprint());
    assert!(!off.mounts.summary().contains("skills"));
    let saved: SandboxMounts = serde_json::from_str(r#"{"git": false}"#).unwrap();
    assert!(saved.skills);
}

#[::core::prelude::v1::test]
fn copies_gh_sign_ins_into_memory_unless_switched_off() {
    let home = Path::new("/home/u");
    let on = run_args(&spec(), home, &[], &[]).join(" ");
    assert!(on.contains("--tmpfs /run/girard/gh:rw,mode=1777"), "{on}");
    assert!(on.contains("-e GH_CONFIG_DIR=/run/girard/gh"), "{on}");
    assert!(
        SandboxMounts::default()
            .summary()
            .contains("your GitHub CLI sign-ins and a home volume of its own")
    );
    let mut mounts = SandboxMounts::default();
    mounts.set(MountKind::GhAuth, false);
    let spec = ContainerSpec { mounts, ..spec() };
    let off = run_args(&spec, home, &[], &[]).join(" ");
    assert!(
        !off.contains("--tmpfs") && !off.contains("GH_CONFIG_DIR"),
        "{off}"
    );
    assert_ne!(spec.fingerprint(), self::spec().fingerprint());
    // Sandboxes saved before the switch existed get the sign-ins.
    let saved: SandboxMounts = serde_json::from_str(r#"{"git": false}"#).unwrap();
    assert!(saved.gh_auth && !saved.git);
}

#[::core::prelude::v1::test]
fn required_mounts_stay_on() {
    let mut mounts = SandboxMounts::default();
    for kind in MountKind::ALL {
        mounts.set(kind, false);
        assert_eq!(mounts.enabled(kind), kind.required(), "{kind:?}");
    }
    assert!(
        MountKind::ALL
            .iter()
            .all(|k| k.required() || !k.off_note().is_empty())
    );
}

#[::core::prelude::v1::test]
fn a_harness_switch_changes_a_containers_fingerprint_but_not_its_image() {
    let codex = ContainerSpec {
        harness: HarnessKind::Codex,
        ..spec()
    };
    assert_eq!(codex.image(), spec().image());
    assert_ne!(codex.fingerprint(), spec().fingerprint());
}

#[::core::prelude::v1::test]
fn a_runtime_switch_changes_a_containers_fingerprint_but_not_its_image() {
    let vm = ContainerSpec {
        runtime: ContainerRuntime::MicroVm,
        ..spec()
    };
    assert_ne!(vm.runtime, spec().runtime);
    assert_eq!(vm.image(), spec().image());
    assert_ne!(vm.fingerprint(), spec().fingerprint());
}

#[::core::prelude::v1::test]
fn an_agent_switch_changes_a_containers_fingerprint_but_not_its_image() {
    let other = ContainerSpec {
        agent_id: "other-agent".into(),
        ..spec()
    };
    assert_eq!(other.image(), spec().image());
    assert_ne!(other.fingerprint(), spec().fingerprint());
}

#[::core::prelude::v1::test]
fn mounts_change_a_containers_fingerprint_but_not_its_image() {
    let mut off = SandboxMounts::default();
    off.set(MountKind::Images, false);
    let other = ContainerSpec {
        mounts: off,
        ..spec()
    };
    assert_eq!(other.image(), spec().image());
    assert_eq!(other.hash(), spec().hash());
    assert_ne!(other.fingerprint(), spec().fingerprint());
    assert!(spec().fingerprint().starts_with(&spec().hash()));
    let joined = run_args(&other, Path::new("/home/u"), &[], &[]).join(" ");
    assert!(
        joined.contains(&format!(
            "--label dev.uxsoft.girard.fingerprint={}",
            other.fingerprint()
        )),
        "{joined}"
    );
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
    assert!(joined.starts_with("run -d --name girard-s1 --label dev.uxsoft.girard.session=s1"));
    for part in [
        "--userns=keep-id",
        "--network=host",
        "--init",
        "-e HOME=/home/u",
        "-v girard-home-dev:/home/u",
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
fn runtimes_are_optional_in_sandbox_configs() {
    let config: crate::sandboxes::SandboxConfig =
        serde_json::from_str(r#"{"name":"Node"}"#).unwrap();
    assert_eq!(config.runtime, ContainerRuntime::Container);
    let vm: crate::sandboxes::SandboxConfig =
        serde_json::from_str(r#"{"name":"VM","runtime":"micro_vm"}"#).unwrap();
    assert_eq!(vm.runtime, ContainerRuntime::MicroVm);
    assert_eq!(config.mounts, SandboxMounts::default());
    let some: crate::sandboxes::SandboxConfig =
        serde_json::from_str(r#"{"name":"Some","mounts":{"images":false}}"#).unwrap();
    assert!(!some.mounts.images);
    assert!(some.mounts.git && some.mounts.git_config && some.mounts.harness);
}

/// Against a real podman (`GIRARD_TEST_PODMAN=1`): builds a small image the
/// way Girard does, starts a session container, runs a command in it at the
/// session's folder, and stops a process in it through its exec guard.
#[::core::prelude::v1::test]
#[ignore = "needs podman and network; run with GIRARD_TEST_PODMAN=1"]
fn podman_runs_sessions_in_containers() {
    let Some(podman) = podman_path() else {
        panic!("set GIRARD_TEST_PODMAN=1 with podman installed");
    };
    let temp = tempfile::tempdir().unwrap();
    let _data = crate::store::TestDataDir::new(temp.path().join("data"));
    let work = temp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    let spec = ContainerSpec {
        agent_id: "girard-itest".into(),
        sandbox_id: "girard-itest".into(),
        sandbox_name: "Test".into(),
        dockerfile: "FROM docker.io/library/alpine:latest\nRUN apk add --no-cache bash\n".into(),
        runtime: ContainerRuntime::Container,
        harness: HarnessKind::ClaudeCode,
        session_id: format!("itest-{}", std::process::id()),
        cwd: work.clone(),
        mounts: SandboxMounts::default(),
        skills: Vec::new(),
    };
    let rt = crate::runtime::rt();
    let log = rt
        .block_on(images::build_for_test(
            &podman,
            &spec.sandbox_id,
            &spec.dockerfile,
        ))
        .unwrap();
    assert!(
        log.contains("Built localhost/girard-sandbox-girard-itest"),
        "{log}"
    );
    let started = std::time::Instant::now();
    let exec = sessions::start_blocking(&spec).unwrap();
    eprintln!("container started in {:?}", started.elapsed());
    // Starting again reuses the running container.
    assert_eq!(sessions::start_blocking(&spec).unwrap(), exec);

    let mut cmd = tokio::process::Command::new("sh");
    cmd.args(["-c", "pwd; echo \"$GREETING\"; touch made-inside; id -u"])
        .current_dir(&work)
        .env("GREETING", "hello from the container");
    let (mut cmd, guard) = exec.wrap(cmd, false);
    let output = rt.block_on(async move { cmd.output().await }).unwrap();
    drop(guard);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines[0], work.display().to_string(), "{stdout}");
    assert_eq!(lines[1], "hello from the container");
    // Files it writes are the user's on the host.
    assert!(work.join("made-inside").is_file());
    assert_eq!(
        lines[2],
        String::from_utf8_lossy(
            &std::process::Command::new("id")
                .arg("-u")
                .output()
                .unwrap()
                .stdout
        )
        .trim()
    );
    // The home folder outside the mounts is the container's own.
    let mut ls = tokio::process::Command::new("sh");
    ls.args(["-c", "ls -A \"$HOME\""]);
    let (mut ls, guard) = exec.wrap(ls, false);
    let listing = rt.block_on(async move { ls.output().await }).unwrap();
    drop(guard);
    let listing = String::from_utf8_lossy(&listing.stdout);
    assert!(
        !listing.contains("Repos") && !listing.contains("Documents"),
        "{listing}"
    );

    // A process ended through its guard is gone inside the container.
    let mut sleep = tokio::process::Command::new("sleep");
    sleep.arg("300");
    let (sleep, guard) = exec.wrap(sleep, false);
    let mut child = sleep.into_std().spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    drop(guard);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let ps = podman_output(&podman, &["exec", &exec.container, "ps"]).unwrap();
    assert!(!ps.contains("sleep 300"), "{ps}");
    let _ = child.kill();
    let _ = child.wait();

    sessions::remove_container(&spec.session_id);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let _ = podman_output(&podman, &["image", "rm", "-f", &spec.image()]);
    let _ = podman_output(
        &podman,
        &["volume", "rm", "-f", &home_volume(&spec.agent_id)],
    );
}

#[test]
fn reads_podman_stats() {
    let stats = parse_stats(
        "girard-s1\t12.5MB / 8.2GB\t1500000000\n\
         girard-s2\t1.5GiB / 16GiB\t<no value>\n\
         girard-s3\t1e+03MB / 2GB\n\
         broken line\n",
    );
    assert_eq!(
        stats,
        [
            ContainerStats {
                session: "s1".into(),
                memory_text: "12.5MB / 8.2GB".into(),
                memory: Some(12_500_000),
                cpu_nanos: Some(1_500_000_000),
            },
            ContainerStats {
                session: "s2".into(),
                memory_text: "1.5GiB / 16GiB".into(),
                memory: Some(1024 * 1024 * 1024 * 3 / 2),
                cpu_nanos: None,
            },
            ContainerStats {
                session: "s3".into(),
                memory_text: "1e+03MB / 2GB".into(),
                memory: Some(1_000_000_000),
                cpu_nanos: None,
            },
        ]
    );
    assert_eq!(parse_size("0B"), Some(0));
    assert_eq!(parse_size("512kB"), Some(512_000));
    assert_eq!(parse_size("1.024e+03kB"), Some(1_024_000));
    assert_eq!(parse_size("12"), None);
    assert_eq!(parse_size("12XB"), None);
}
