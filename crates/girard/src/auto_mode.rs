//! Who decides auto mode's permission requests: the global choice in
//! Settings → Auto mode, saved in `auto-mode.json`. The decision model's API
//! key, when it needs one, is kept in the keychain.

use serde::{Deserialize, Serialize};

const FILE: &str = "auto-mode.json";
/// Keychain service of the decision model's API key, under Girard's prefix;
/// the account is its base URL.
fn key_service() -> String {
    format!("{}auto-decider", secrets::SERVICE_PREFIX)
}

/// Who decides.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Decider {
    /// The harness's own auto mode where it has one (Claude Code's
    /// server-side check, Codex's `auto_review`), Girard's reviewer on the
    /// session's model elsewhere.
    #[default]
    HarnessDefault,
    /// Girard's reviewer on the session's own model, for every harness.
    SessionModel,
    /// Girard's reviewer on a chosen model of a connected provider.
    Model {
        provider_id: String,
        model_id: String,
    },
    /// A decision model (TypeSafe's `/v1/systemone`: Jev, Laya, Ollaya).
    DecisionModel {
        base_url: String,
        model: String,
        #[serde(default = "default_threshold")]
        threshold: f32,
    },
}

impl Decider {
    /// Whether Girard's reviewer decides for every harness, rather than
    /// only where the harness has no auto mode of its own.
    pub fn girard_decides(&self) -> bool {
        !matches!(self, Decider::HarnessDefault)
    }
}

pub fn default_threshold() -> f32 {
    0.7
}

/// A decision model service the settings offer to fill in.
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    pub base_url: &'static str,
    pub model: &'static str,
    /// What to tell the user about it.
    pub detail: &'static str,
    /// The key it takes when it needs none of the user's own.
    pub default_key: Option<&'static str>,
}

pub const PRESETS: [Preset; 3] = [
    Preset {
        id: "jev",
        label: "Jev",
        base_url: "https://api.typesafe.ai",
        model: "jev-latest",
        detail: "TypeSafe's hosted decision model. Needs an API key.",
        default_key: None,
    },
    Preset {
        id: "laya",
        label: "Laya",
        base_url: "http://localhost:8000",
        model: "english",
        detail: "Open (Apache 2.0) and local: pip install \"laya[serve]\", then laya-serve.",
        default_key: None,
    },
    Preset {
        id: "ollaya",
        label: "Ollaya",
        base_url: "http://localhost:11435",
        model: "winnow:e4b",
        detail: "A local server for decision models, like Ollama.",
        default_key: Some("local"),
    },
];

pub fn load() -> Decider {
    crate::store::read_json(&crate::store::data_dir().join(FILE)).unwrap_or_default()
}

pub fn save(decider: &Decider) -> anyhow::Result<()> {
    let bytes = serde_json::to_vec_pretty(decider)?;
    crate::store::write_atomic(&crate::store::data_dir().join(FILE), &bytes)
}

/// The decision model's API key for `base_url`: the user's, else the
/// preset's stand-in.
pub fn api_key(base_url: &str) -> Option<String> {
    secrets::load(&key_service(), base_url)
        .ok()
        .flatten()
        .filter(|k| !k.is_empty())
        .or_else(|| {
            PRESETS
                .iter()
                .find(|p| p.base_url == base_url)
                .and_then(|p| p.default_key)
                .map(str::to_string)
        })
}

/// Whether the user saved a key for `base_url`.
pub fn has_saved_key(base_url: &str) -> bool {
    secrets::load(&key_service(), base_url)
        .ok()
        .flatten()
        .is_some_and(|k| !k.is_empty())
}

pub fn save_api_key(base_url: &str, key: &str) -> anyhow::Result<()> {
    if key.trim().is_empty() {
        secrets::clear(&key_service(), base_url)
    } else {
        secrets::save(&key_service(), base_url, key.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes_and_defaults_to_the_harness() {
        assert_eq!(
            serde_json::from_str::<Decider>("{}").ok(),
            None,
            "a tag is needed"
        );
        assert_eq!(Decider::default(), Decider::HarnessDefault);
        for decider in [
            Decider::HarnessDefault,
            Decider::SessionModel,
            Decider::Model {
                provider_id: "ollama".into(),
                model_id: "qwen3:8b".into(),
            },
            Decider::DecisionModel {
                base_url: "http://localhost:8000".into(),
                model: "english".into(),
                threshold: 0.8,
            },
        ] {
            let json = serde_json::to_string(&decider).unwrap();
            assert_eq!(serde_json::from_str::<Decider>(&json).unwrap(), decider);
        }
        let old: Decider =
            serde_json::from_str(r#"{"kind":"decision-model","base_url":"u","model":"m"}"#)
                .unwrap();
        assert!(matches!(old, Decider::DecisionModel { threshold, .. } if threshold == 0.7));
        assert!(!Decider::HarnessDefault.girard_decides());
        assert!(Decider::SessionModel.girard_decides());
    }
}
