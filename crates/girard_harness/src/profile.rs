//! How much the harness decides for the model.
//!
//! [`Profile::Freehand`] follows the Freehand paper (arXiv 2612.02442): a
//! short descriptive prompt, one shell tool whose timeout the model sets,
//! and a context the model manages itself with a meter to go by.
//! [`Profile::Guided`] is for models that do better with presets: file
//! tools, a prescriptive prompt and compaction at a threshold. The defaults
//! of each knob are what the benchmark (`docs/benchmarks.md`) settled on;
//! [`Overrides`] changes them for an experiment.

use serde::{Deserialize, Serialize};

/// The environment variable that picks the profile: `auto` (the default),
/// `freehand` or `guided`.
pub const PROFILE_VAR: &str = "GIRARD_HARNESS_PROFILE";
/// The environment variable holding [`Overrides`] as JSON.
pub const OVERRIDES_VAR: &str = "GIRARD_HARNESS_OVERRIDES";

/// The profile choices the setting offers.
pub const CHOICES: [&str; 3] = ["auto", "freehand", "guided"];

/// The profile the user picked in Settings (`auto`, `freehand` or
/// `guided`), kept in `settings.json` in the harness's folder.
pub fn saved_choice(state_dir: &std::path::Path) -> String {
    std::fs::read(state_dir.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["profile"].as_str().map(str::to_string))
        .filter(|c| CHOICES.contains(&c.as_str()))
        .unwrap_or_else(|| "auto".into())
}

/// Saves the profile the user picked.
pub fn save_choice(state_dir: &std::path::Path, choice: &str) -> anyhow::Result<()> {
    let body = serde_json::to_vec_pretty(&serde_json::json!({ "profile": choice }))?;
    crate::transcript::write_atomic(&state_dir.join("settings.json"), &body)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    Freehand,
    Guided,
}

impl Profile {
    pub fn id(self) -> &'static str {
        match self {
            Self::Freehand => "freehand",
            Self::Guided => "guided",
        }
    }

    /// The profile `choice` (`auto`, `freehand`, `guided`) means for `model`.
    pub fn resolve(choice: Option<&str>, model: &str) -> Self {
        match choice.map(str::trim) {
            Some("freehand") => Self::Freehand,
            Some("guided") => Self::Guided,
            _ => Self::for_model(model),
        }
    }

    /// The profile Auto picks. The paper found presets help weaker models
    /// (Sonnet- and Sol-tier on Terminal-Bench); on our benchmark even a
    /// 7.5B local model (gemma4) did as well with Freehand as with Guided,
    /// on half the input tokens and two thirds the time (docs/benchmarks.md,
    /// E1). So Auto picks Freehand for every model; Guided stays a choice.
    pub fn for_model(model: &str) -> Self {
        let _ = model;
        Self::Freehand
    }
}

/// Changes to a profile's knobs, for experiments.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Overrides {
    /// Append the meter line to every tool result.
    pub footer: Option<bool>,
    /// A command's timeout when the model gives none, in seconds.
    pub bash_timeout_s: Option<u64>,
    /// The most characters of a command's output the model sees.
    pub max_output_chars: Option<usize>,
    /// Save a long output's whole text to a file the model can read.
    pub spill: Option<bool>,
    /// Let the model edit its transcript.
    pub self_managed_context: Option<bool>,
    /// Compact once the context passes this share of the window.
    pub compact_at: Option<f64>,
    /// Text added to the end of the system prompt.
    pub prompt_suffix: Option<String>,
    /// Offer the file tools (Read, Edit, Write, Grep, Glob).
    pub file_tools: Option<bool>,
}

impl Overrides {
    /// Reads [`OVERRIDES_VAR`]'s JSON; malformed JSON is logged and ignored.
    pub fn parse(json: Option<&str>) -> Self {
        match json.filter(|j| !j.trim().is_empty()) {
            Some(json) => serde_json::from_str(json).unwrap_or_else(|e| {
                tracing::warn!("{OVERRIDES_VAR} is not valid: {e}");
                Self::default()
            }),
            None => Self::default(),
        }
    }
}

/// A profile with its knobs worked out.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub profile: Profile,
    pub footer: bool,
    pub bash_timeout_s: u64,
    pub max_timeout_s: u64,
    pub max_output_chars: usize,
    pub spill: bool,
    pub self_managed_context: bool,
    /// Compact once the context passes this share of the window; `None`
    /// compacts only when the next request would not fit.
    pub compact_at: Option<f64>,
    pub prompt_suffix: String,
    pub file_tools: bool,
}

impl Settings {
    pub fn new(profile: Profile, overrides: &Overrides) -> Self {
        let base = match profile {
            Profile::Freehand => Self {
                profile,
                footer: true,
                // Ten minutes, not Freehand's two: on our benchmark (E5) the
                // same score on 44% fewer tokens, without long commands cut
                // off and run again.
                bash_timeout_s: 600,
                max_timeout_s: 86_400,
                max_output_chars: 30_000,
                spill: true,
                self_managed_context: true,
                compact_at: None,
                prompt_suffix: String::new(),
                file_tools: false,
            },
            Profile::Guided => Self {
                profile,
                footer: false,
                bash_timeout_s: 120,
                max_timeout_s: 3_600,
                max_output_chars: 30_000,
                spill: true,
                self_managed_context: false,
                compact_at: Some(0.85),
                prompt_suffix: String::new(),
                file_tools: true,
            },
        };
        Self {
            profile,
            footer: overrides.footer.unwrap_or(base.footer),
            bash_timeout_s: overrides.bash_timeout_s.unwrap_or(base.bash_timeout_s),
            max_timeout_s: base.max_timeout_s,
            max_output_chars: overrides
                .max_output_chars
                .unwrap_or(base.max_output_chars)
                .max(1_000),
            spill: overrides.spill.unwrap_or(base.spill),
            self_managed_context: overrides
                .self_managed_context
                .unwrap_or(base.self_managed_context),
            compact_at: overrides.compact_at.or(base.compact_at),
            prompt_suffix: overrides.prompt_suffix.clone().unwrap_or_default(),
            file_tools: overrides.file_tools.unwrap_or(base.file_tools),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_picks_freehand_and_overrides_apply() {
        assert_eq!(Profile::resolve(None, "claude-opus-5-5"), Profile::Freehand);
        assert_eq!(
            Profile::resolve(Some("auto"), "gemma4:latest"),
            Profile::Freehand
        );
        assert_eq!(
            Profile::resolve(Some("guided"), "claude-opus-5-5"),
            Profile::Guided
        );
        assert_eq!(
            Profile::resolve(Some("freehand"), "gpt-5-mini"),
            Profile::Freehand
        );
        let o = Overrides::parse(Some(r#"{"footer": false, "bash_timeout_s": 600}"#));
        let s = Settings::new(Profile::Freehand, &o);
        assert!(!s.footer);
        assert_eq!(s.bash_timeout_s, 600);
        assert!(s.self_managed_context);
        assert_eq!(Overrides::parse(Some("{nope")), Overrides::default());
    }
}
