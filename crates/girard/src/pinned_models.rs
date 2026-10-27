//! The models pinned to the top level of every model picker.

use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::store::SettingFile;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PinnedModels {
    /// In the order they were pinned.
    pub models: Vec<PinnedModel>,
}
impl Global for PinnedModels {}

impl SettingFile for PinnedModels {
    const FILE: &'static str = "pinned_models.json";
    const WHAT: &'static str = "the pinned models";
}

/// A model of a particular provider.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedModel {
    pub provider: String,
    pub model: String,
}

impl PinnedModels {
    fn contains(&self, provider: &str, model: &str) -> bool {
        self.models
            .iter()
            .any(|p| p.provider == provider && p.model == model)
    }

    /// Pins the model at the end, or unpins it if it was pinned.
    fn toggled(mut self, provider: &str, model: &str) -> Self {
        if self.contains(provider, model) {
            self.models
                .retain(|p| !(p.provider == provider && p.model == model));
        } else {
            self.models.push(PinnedModel {
                provider: provider.into(),
                model: model.into(),
            });
        }
        self
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(PinnedModels::load());
}

pub fn pinned(cx: &App) -> Vec<PinnedModel> {
    cx.try_global::<PinnedModels>()
        .map(|prefs| prefs.models.clone())
        .unwrap_or_default()
}

pub fn is_pinned(provider: &str, model: &str, cx: &App) -> bool {
    cx.try_global::<PinnedModels>()
        .is_some_and(|prefs| prefs.contains(provider, model))
}

pub fn toggle(provider: &str, model: &str, window: &mut Window, cx: &mut App) {
    let value = cx
        .try_global::<PinnedModels>()
        .cloned()
        .unwrap_or_default()
        .toggled(provider, model);
    value.save(window, cx);
}

#[cfg(test)]
mod tests {
    use super::{PinnedModel, PinnedModels};

    fn pin(provider: &str, model: &str) -> PinnedModel {
        PinnedModel {
            provider: provider.into(),
            model: model.into(),
        }
    }

    #[test]
    fn toggling_pins_in_order_and_unpins() {
        let prefs = PinnedModels::default()
            .toggled("claude", "opus")
            .toggled("copilot", "gpt-5")
            .toggled("copilot", "opus");
        assert_eq!(
            prefs.models,
            [
                pin("claude", "opus"),
                pin("copilot", "gpt-5"),
                pin("copilot", "opus")
            ]
        );
        let prefs = prefs.toggled("copilot", "gpt-5");
        assert_eq!(
            prefs.models,
            [pin("claude", "opus"), pin("copilot", "opus")]
        );
    }
}
