//! The canvas: tool tabs in the collapsible right-hand panel, kept per
//! project. The tools themselves are placeholders for now.

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, v_flex};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanvasTool {
    Diff,
    Files,
    Markdown,
    Browser,
}

impl CanvasTool {
    pub const ALL: [Self; 4] = [Self::Diff, Self::Files, Self::Markdown, Self::Browser];

    pub fn label(self) -> &'static str {
        match self {
            Self::Diff => "Diff",
            Self::Files => "Files",
            Self::Markdown => "Markdown",
            Self::Browser => "Browser",
        }
    }

    pub fn icon(self) -> Icon {
        Icon::new(match self {
            Self::Diff => Lucide::GitCompare,
            Self::Files => Lucide::FolderTree,
            Self::Markdown => Lucide::FileText,
            Self::Browser => Lucide::Globe,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CanvasTab {
    pub id: String,
    pub tool: CanvasTool,
}

/// The open tabs of one scope (a project, or a session outside one).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CanvasTabs {
    #[serde(default)]
    pub tabs: Vec<CanvasTab>,
    #[serde(default)]
    pub active: Option<String>,
}

impl CanvasTabs {
    /// Appends a tab for `tool` and activates it.
    pub fn add(&mut self, tool: CanvasTool) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        self.tabs.push(CanvasTab {
            id: id.clone(),
            tool,
        });
        self.active = Some(id.clone());
        id
    }

    pub fn select(&mut self, id: &str) {
        if self.tabs.iter().any(|t| t.id == id) {
            self.active = Some(id.to_string());
        }
    }

    /// Closes a tab; closing the active one activates its right neighbour,
    /// else its left one.
    pub fn close(&mut self, id: &str) {
        let Some(ix) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        self.tabs.remove(ix);
        if self.active.as_deref() == Some(id) {
            self.active = self
                .tabs
                .get(ix)
                .or_else(|| ix.checked_sub(1).and_then(|i| self.tabs.get(i)))
                .map(|t| t.id.clone());
        }
    }

    /// The active tab, or the first when the stored one is gone.
    pub fn active_tab(&self) -> Option<&CanvasTab> {
        self.active
            .as_deref()
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
            .or(self.tabs.first())
    }
}

/// Stands in for a tool until it's implemented.
pub fn placeholder(tool: CanvasTool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .child(tool.icon().size(px(32.)).text_color(theme.muted_foreground))
        .child(div().font_semibold().child(tool.label()))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Coming soon"),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(n: usize) -> (CanvasTabs, Vec<String>) {
        let mut tabs = CanvasTabs::default();
        let ids = (0..n).map(|_| tabs.add(CanvasTool::Diff)).collect();
        (tabs, ids)
    }

    #[::core::prelude::v1::test]
    fn adding_activates_and_allows_duplicates() {
        let (tabs, ids) = tabs(2);
        assert_eq!(tabs.tabs.len(), 2);
        assert_ne!(ids[0], ids[1]);
        assert_eq!(tabs.active_tab().unwrap().id, ids[1]);
    }

    #[::core::prelude::v1::test]
    fn select_ignores_unknown_ids() {
        let (mut tabs, ids) = tabs(2);
        tabs.select(&ids[0]);
        assert_eq!(tabs.active.as_deref(), Some(ids[0].as_str()));
        tabs.select("missing");
        assert_eq!(tabs.active.as_deref(), Some(ids[0].as_str()));
    }

    #[::core::prelude::v1::test]
    fn closing_the_active_tab_activates_a_neighbour() {
        let (mut tabs, ids) = tabs(3);
        tabs.select(&ids[1]);
        tabs.close(&ids[1]);
        assert_eq!(tabs.active.as_deref(), Some(ids[2].as_str()));
        tabs.close(&ids[2]);
        assert_eq!(tabs.active.as_deref(), Some(ids[0].as_str()));
        tabs.close(&ids[0]);
        assert!(tabs.active.is_none());
        assert!(tabs.active_tab().is_none());
    }

    #[::core::prelude::v1::test]
    fn closing_an_inactive_tab_keeps_the_active_one() {
        let (mut tabs, ids) = tabs(3);
        tabs.close(&ids[0]);
        assert_eq!(tabs.active.as_deref(), Some(ids[2].as_str()));
        assert_eq!(tabs.tabs.len(), 2);
    }

    #[::core::prelude::v1::test]
    fn tools_serialize_in_snake_case() {
        assert_eq!(
            serde_json::to_string(&CanvasTool::Markdown).unwrap(),
            r#""markdown""#
        );
    }
}
