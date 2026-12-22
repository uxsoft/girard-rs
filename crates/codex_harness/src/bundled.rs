//! Which models the installed Codex has metadata for.

use std::{
    collections::BTreeMap,
    io::Read as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    time::{Duration, SystemTime},
};

use agent_core::Locked as _;

use anyhow::{Context as _, Result, ensure};
use serde_json::Value;

/// How long Codex gets to list its models (it takes about 10 ms).
const TIMEOUT: Duration = Duration::from_secs(2);

/// The models CLI 0.175 bundles, for a Codex that can't be asked. Those of
/// 0.160 on are among them.
const ASSUMED: [&str; 14] = [
    "gpt-6.2-sol",
    "gpt-6.2-astra",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-5.6-sol",
    "gpt-5.6-terra",
    "gpt-5.6-luna",
    "gpt-5.5",
    "gpt-daybreak-blue-latest",
    "gpt-daybreak-red-latest",
    "codex-auto-review",
];
/// The newest GPT version in [`ASSUMED`].
const NEWEST: (u32, u32) = (6, 2);

/// The models in the catalog bundled with a Codex CLI.
#[derive(Clone, Debug)]
pub(super) struct Bundled {
    slugs: Vec<String>,
    /// The list is [`ASSUMED`]: a later Codex may know later models.
    assumed: bool,
}

impl Bundled {
    /// Asks the Codex at `binary`, in the environment `env` adds to, once
    /// per build of it: its catalog is part of the binary.
    pub fn of(binary: &Path, env: &[(String, String)]) -> Self {
        static ASKED: Mutex<BTreeMap<(PathBuf, Option<SystemTime>), Bundled>> =
            Mutex::new(BTreeMap::new());
        let build = std::fs::metadata(binary).and_then(|m| m.modified()).ok();
        let key = (binary.to_path_buf(), build);
        if let Some(known) = ASKED.locked().get(&key) {
            return known.clone();
        }
        match ask(binary, env) {
            Ok(bundled) => {
                ASKED.locked().insert(key, bundled.clone());
                bundled
            }
            Err(e) => {
                tracing::debug!("assuming which models Codex knows: {e:#}");
                Self::assumed()
            }
        }
    }

    /// For a Codex that isn't at hand, such as a container's.
    pub fn assumed() -> Self {
        Self {
            slugs: ASSUMED.map(str::to_string).into(),
            assumed: true,
        }
    }

    /// Whether Codex finds metadata for the model `id`. It looks for a slug
    /// `id` starts with, then for one after a single `namespace/`
    /// (`find_model_from_candidates` in its `models-manager`).
    pub fn knows(&self, id: &str) -> bool {
        let namespaced = id.split_once('/').filter(|(namespace, name)| {
            !name.contains('/')
                && !namespace.is_empty()
                && namespace
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
        self.lists(id) || namespaced.is_some_and(|(_, name)| self.lists(name))
    }

    fn lists(&self, name: &str) -> bool {
        self.slugs.iter().any(|slug| name.starts_with(slug))
            || self.assumed && gpt_version(name).is_some_and(|v| v > NEWEST)
    }
}

/// The version in `gpt-<major>[.<minor>][-…]`.
fn gpt_version(name: &str) -> Option<(u32, u32)> {
    let version = name.strip_prefix("gpt-")?.split('-').next()?;
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The models `codex debug models --bundled` lists.
fn ask(binary: &Path, env: &[(String, String)]) -> Result<Bundled> {
    let mut child = Command::new(binary)
        .args(["debug", "models", "--bundled"])
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child.stdout.take().context("no output")?;
    let (read, output) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = Vec::new();
        let _ = read.send(stdout.read_to_end(&mut text).map(|_| text));
    });
    let output = output.recv_timeout(TIMEOUT);
    // Done writing, or not answering.
    child.kill().ok();
    child.wait().ok();
    parse(&output.context("no answer")??)
}

fn parse(catalog: &[u8]) -> Result<Bundled> {
    let catalog: Value = serde_json::from_slice(catalog)?;
    let slugs: Vec<String> = catalog["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| Some(m["slug"].as_str()?.to_string()))
        .collect();
    ensure!(!slugs.is_empty(), "it lists no models");
    Ok(Bundled {
        slugs,
        assumed: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_looked_up_the_way_codex_does() {
        let bundled = Bundled::assumed();
        for id in [
            "gpt-5.5",
            "gpt-6-sol",
            "gpt-6-sol-2026-06-01",
            "openai/gpt-6-sol",
            "gpt-daybreak-red-latest",
            // Later than the list.
            "gpt-6.3-sol",
            "gpt-7",
        ] {
            assert!(bundled.knows(id), "{id}");
        }
        for id in [
            "claude-haiku-4.5",
            "anthropic/claude-sonnet-5",
            "gemini-3-pro",
            "gpt-oss:20b",
            "openai/gpt-oss-120b",
            // OpenAI's own, but not in the catalog.
            "o3",
            "o4-mini",
            "gpt-4o",
            "gpt-4.1",
            "gpt-5-mini",
            "codex-mini",
            // Codex looks behind one namespace only.
            "router/openai/gpt-6-sol",
        ] {
            assert!(!bundled.knows(id), "{id}");
        }
    }

    #[test]
    fn codex_says_which_models_it_bundles() {
        let bundled = parse(br#"{"models":[{"slug":"o3"},{"slug":"gpt-6-sol"}]}"#).unwrap();
        assert!(bundled.knows("o3") && bundled.knows("gpt-6-sol"));
        // The real list counts, not the assumed one.
        assert!(!bundled.knows("gpt-5.5") && !bundled.knows("gpt-7"));
        assert!(parse(b"not json").is_err());
        assert!(parse(br#"{"models":[]}"#).is_err());
    }

    #[test]
    fn a_codex_that_does_not_say_is_assumed_to_know_the_usual() {
        // `echo` answers with its arguments.
        for binary in ["echo", "girard-no-such-codex"] {
            let bundled = Bundled::of(Path::new(binary), &[]);
            assert!(bundled.assumed, "{binary}");
            assert!(bundled.knows("gpt-6-sol") && !bundled.knows("o3"));
        }
    }

    /// `cargo test -p codex_harness -- --ignored`, after a Codex update.
    #[test]
    #[ignore = "needs the Codex CLI"]
    fn the_assumed_models_are_those_of_the_installed_codex() {
        let binary = agent_core::HarnessKind::Codex.locate().unwrap();
        let mut slugs = ask(&binary, &[]).unwrap().slugs;
        slugs.sort();
        let mut assumed = ASSUMED.map(str::to_string);
        assumed.sort();
        assert_eq!(slugs, assumed);
    }
}
