//! Claude Code's `Artifact` tool publishes pages, such as design variants,
//! to claude.ai. The link lives in the tool's result; this card puts it
//! under the call with a way to open it.

use super::*;
use crate::design::px;
use crate::session::SessionEvent;
use gpui_kit::component::WindowExt as _;

/// A page an `Artifact` call published.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactLink {
    pub url: String,
    pub title: String,
    pub version: Option<u32>,
}

impl ArtifactLink {
    /// The artifact's id: the last part of its path, the same in every
    /// version.
    pub fn id(&self) -> &str {
        artifact_id(&self.url).unwrap_or(&self.url)
    }
}

/// The tool that publishes artifacts.
pub const ARTIFACT_TOOL: &str = "Artifact";

/// The id of a claude.ai artifact `url`, if it is one.
pub fn artifact_id(url: &str) -> Option<&str> {
    let path = url
        .strip_prefix("https://claude.ai/")?
        .split(['?', '#'])
        .next()?;
    let id = path
        .strip_prefix("artifact/")
        .or_else(|| path.strip_prefix("code/artifact/"))?;
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    (!id.is_empty() && id.chars().all(valid)).then_some(id)
}

/// The first claude.ai artifact link in `text`.
fn find_artifact_url(text: &str) -> Option<&str> {
    let mut rest = text;
    while let Some(start) = rest.find("https://claude.ai/") {
        let candidate = &rest[start..];
        let end = candidate
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | '"' | '\'' | '<' | '>' | ','))
            .unwrap_or(candidate.len());
        let url = candidate[..end].trim_end_matches(['.', ':', ';']);
        if artifact_id(url).is_some() {
            return Some(url);
        }
        rest = &candidate[end.max(1)..];
    }
    None
}

/// The page an `Artifact` call published: from a publish (`action` absent
/// or `publish`) or a create from a type, once it succeeded.
pub fn artifact_link(input: &Value, result: Option<&str>, is_error: bool) -> Option<ArtifactLink> {
    let result = result?;
    if is_error {
        return None;
    }
    match input["action"].as_str() {
        None | Some("publish") => {}
        _ => return None,
    }
    // An asset upload stores a file; the page itself doesn't change.
    if input["asset"].as_bool() == Some(true) {
        return None;
    }
    let url = find_artifact_url(result).map(str::to_string).or_else(|| {
        input["url"]
            .as_str()
            .filter(|u| artifact_id(u).is_some())
            .map(str::to_string)
    })?;
    let title = input["title"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .or_else(|| {
            input["file_path"]
                .as_str()
                .and_then(|p| std::path::Path::new(p).file_name())
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "Artifact".into());
    Some(ArtifactLink {
        url,
        title,
        version: version(result),
    })
}

/// The `N` of the first "Version N" in a publish result.
fn version(result: &str) -> Option<u32> {
    let after = &result[result.find("Version ")? + "Version ".len()..];
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// The card under an `Artifact` call that published `link`.
pub(super) fn render(
    session: &Entity<Session>,
    ix: usize,
    link: ArtifactLink,
    nested: bool,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let brand = design::brand(cx);
    let where_ = link.url.trim_start_matches("https://");
    let detail = match link.version {
        Some(v) => format!("Version {v} · {where_}"),
        None => where_.to_string(),
    };
    let open = {
        let session = session.clone();
        let url = link.url.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let url = url.clone();
            session.update(cx, |_, cx| cx.emit(SessionEvent::OpenArtifact { url }));
        }
    };
    let external = {
        let url = link.url.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| cx.open_url(&url)
    };
    let copy = {
        let url = link.url.clone();
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
            window.push_notification("Copied the link", cx);
        }
    };
    h_flex()
        .w_full()
        .when(nested, |d| d.pl_6())
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .flex_wrap()
                .items_center()
                .px_3()
                .py_2()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(icon_tile(IconName::Globe, &brand))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(160.))
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(link.title.clone()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(detail),
                        ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            design::compact_button(("artifact-open", ix))
                                .label("Open")
                                .xsmall()
                                .primary()
                                .tooltip("Show the page in the canvas")
                                .on_click(open),
                        )
                        .child(
                            design::compact_button(("artifact-external", ix))
                                .icon(IconName::ExternalLink)
                                .xsmall()
                                .ghost()
                                .tooltip("Open in your browser")
                                .on_click(external),
                        )
                        .child(
                            design::compact_button(("artifact-copy", ix))
                                .icon(IconName::Copy)
                                .xsmall()
                                .ghost()
                                .tooltip("Copy link")
                                .on_click(copy),
                        ),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    const PUBLISHED: &str = "Published /tmp/x/index.html at https://claude.ai/artifact/UWiv8N3vmyAxybna4LDtuw (Version 1, version id 1792947540-d8ba) Icon: \"compare\".";
    const UPDATED: &str = "Updated the Artifact at https://claude.ai/artifact/AjHRmxvm3kLLqDjMGmWAWC (Version 9, version id 1793481737-502f) with /tmp/a/D-Disk.dc.html";

    #[test]
    fn finds_the_published_page() {
        let link = artifact_link(
            &json!({"file_path": "/tmp/x/index.html", "icon": "compare"}),
            Some(PUBLISHED),
            false,
        )
        .unwrap();
        assert_eq!(
            link.url,
            "https://claude.ai/artifact/UWiv8N3vmyAxybna4LDtuw"
        );
        assert_eq!(link.title, "index.html");
        assert_eq!(link.version, Some(1));
        assert_eq!(link.id(), "UWiv8N3vmyAxybna4LDtuw");

        let link = artifact_link(
            &json!({"url": "https://claude.ai/artifact/AjHRmxvm3kLLqDjMGmWAWC", "file_path": "/tmp/a/D-Disk.dc.html"}),
            Some(UPDATED),
            false,
        )
        .unwrap();
        assert_eq!(link.version, Some(9));
        assert_eq!(link.title, "D-Disk.dc.html");
    }

    #[test]
    fn a_type_create_takes_its_title() {
        let link = artifact_link(
            &json!({"type_url": "https://claude.ai/artifact/QKN21svewxgyPb6SYRqWnd", "title": "Variants"}),
            Some("Created the Artifact https://claude.ai/code/artifact/abc-123. Read these pages first: https://claude.ai/artifact/QKN21svewxgyPb6SYRqWnd"),
            false,
        )
        .unwrap();
        assert_eq!(link.url, "https://claude.ai/code/artifact/abc-123");
        assert_eq!(link.title, "Variants");
        assert_eq!(link.version, None);
    }

    #[test]
    fn other_calls_publish_nothing() {
        assert_eq!(
            artifact_link(&json!({"file_path": "/a.html"}), Some(PUBLISHED), true),
            None
        );
        assert_eq!(
            artifact_link(&json!({"file_path": "/a.html"}), None, false),
            None
        );
        for action in ["read", "list", "quickstart", "open", "delete"] {
            assert_eq!(
                artifact_link(
                    &json!({"action": action, "url": "https://claude.ai/artifact/x"}),
                    Some(PUBLISHED),
                    false
                ),
                None
            );
        }
        assert_eq!(
            artifact_link(
                &json!({"asset": true, "url": "https://claude.ai/artifact/x"}),
                Some(PUBLISHED),
                false
            ),
            None
        );
        assert_eq!(
            artifact_link(&json!({}), Some("see https://claude.ai/new"), false),
            None
        );
    }

    #[test]
    fn artifact_ids() {
        assert_eq!(
            artifact_id("https://claude.ai/artifact/a_b-1?x=1"),
            Some("a_b-1")
        );
        assert_eq!(
            artifact_id("https://claude.ai/code/artifact/u-u"),
            Some("u-u")
        );
        assert_eq!(artifact_id("https://claude.ai/artifact/"), None);
        assert_eq!(artifact_id("https://example.com/artifact/x"), None);
    }
}
