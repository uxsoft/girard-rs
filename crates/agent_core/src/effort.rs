//! Model capabilities are data, not inferred from model-name prefixes.
use crate::{HarnessKind, ModelInfo, ProviderKind, Route, WireApi, route};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortLevel {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortCapabilities {
    pub levels: Vec<EffortLevel>,
    pub default: Option<String>,
}
impl EffortCapabilities {
    pub fn new(levels: &[&str], default: Option<&str>) -> Self {
        Self {
            levels: levels
                .iter()
                .map(|id| EffortLevel {
                    id: id.to_string(),
                    label: match *id {
                        "xhigh" => "Extra high".into(),
                        _ => {
                            let mut s = id.to_string();
                            if let Some(c) = s.get_mut(0..1) {
                                c.make_ascii_uppercase();
                            }
                            s
                        }
                    },
                    description: String::new(),
                })
                .collect(),
            default: default.map(str::to_string),
        }
    }
    pub fn supports(&self, value: &str) -> bool {
        self.levels.iter().any(|l| l.id == value)
    }
    pub fn label(&self, value: &str) -> String {
        self.levels
            .iter()
            .find(|l| l.id == value)
            .map(|l| l.label.clone())
            .unwrap_or_else(|| value.into())
    }
}
impl ModelInfo {
    /// Intersection of provider metadata, harness vocabulary and gateway transport.
    pub fn effort_for(
        &self,
        harness: HarnessKind,
        provider: ProviderKind,
    ) -> Option<EffortCapabilities> {
        let route = route(harness, provider)?;
        let mut caps = self.effort.clone()?;
        if let Route::Gateway(wire) | Route::Direct(wire) = route {
            if !self.wires.contains(&wire) && !self.wires.contains(&WireApi::ChatCompletions) {
                return Some(EffortCapabilities::default());
            }
        }
        caps.levels.retain(|l| match harness {
            HarnessKind::ClaudeCode => {
                matches!(l.id.as_str(), "low" | "medium" | "high" | "xhigh" | "max")
            }
            HarnessKind::Codex | HarnessKind::CopilotCli => matches!(
                l.id.as_str(),
                "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            ),
        });
        if caps.default.as_deref().is_some_and(|d| !caps.supports(d)) {
            caps.default = None;
        }
        if harness != HarnessKind::ClaudeCode && caps.default.is_none() {
            return Some(EffortCapabilities::default());
        }
        Some(caps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn route_and_harness_intersection() {
        let mut model = ModelInfo::new("arbitrary", "Model");
        assert_eq!(
            model.effort_for(HarnessKind::Codex, ProviderKind::ChatGpt),
            None
        );
        model.effort = Some(EffortCapabilities::new(
            &["none", "high", "future"],
            Some("high"),
        ));
        model.wires = vec![WireApi::ChatCompletions];
        let c = model
            .effort_for(HarnessKind::ClaudeCode, ProviderKind::Copilot)
            .unwrap();
        assert_eq!(
            c.levels.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(),
            ["high"]
        );
        assert_eq!(c.default.as_deref(), Some("high"));
        model.wires = vec![WireApi::Messages];
        assert!(
            model
                .effort_for(HarnessKind::Codex, ProviderKind::Copilot)
                .unwrap()
                .levels
                .is_empty()
        );
        assert_eq!(
            model.effort_for(HarnessKind::Codex, ProviderKind::ClaudeSubscription),
            None
        );
    }
}
