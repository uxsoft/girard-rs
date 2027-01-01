//! A page as text: its accessibility tree, one line per element, with the
//! refs that name elements to the other tools.

use std::collections::HashMap;

use serde_json::Value;

use super::state::Element;

/// Longest snapshot, in characters.
const MAX_CHARS: usize = 50_000;
/// Longest name or value of one element.
const MAX_TEXT_CHARS: usize = 1000;
/// Deepest nesting shown.
const MAX_DEPTH: usize = 200;

/// The accessibility tree of one frame's document.
pub struct Document {
    pub session: String,
    /// `AXNode`s, the root first.
    pub nodes: Vec<Value>,
    /// The element that embeds it; `None` for the page's own document.
    pub owner: Option<Element>,
}

/// `text` cut to `max` characters.
pub fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

struct Writer<'a, F> {
    documents: Vec<(&'a Document, HashMap<&'a str, &'a Value>)>,
    reference: F,
    out: String,
    chars: usize,
    cut: bool,
}

/// `documents` as text, or only the part within element `only`; `None` when
/// that isn't there. `reference` gives an element's ref.
pub fn render(
    documents: &[Document],
    only: Option<&Element>,
    reference: impl FnMut(Element) -> u64,
) -> Option<String> {
    let mut writer = Writer {
        documents: documents
            .iter()
            .map(|document| {
                let nodes = document
                    .nodes
                    .iter()
                    .filter_map(|node| Some((node["nodeId"].as_str()?, node)))
                    .collect();
                (document, nodes)
            })
            .collect(),
        reference,
        out: String::new(),
        chars: 0,
        cut: false,
    };
    match only {
        None => {
            let root = documents.iter().position(|d| d.owner.is_none())?;
            writer.document(root, 0);
        }
        Some(element) => {
            let (document, node) = documents.iter().enumerate().find_map(|(ix, document)| {
                let node = document.nodes.iter().find(|node| {
                    document.session == element.session
                        && node["backendDOMNodeId"].as_i64() == Some(element.node)
                })?;
                Some((ix, node))
            })?;
            writer.node(document, node, "", 0, 0);
        }
    }
    let mut out = writer.out;
    if writer.cut {
        out.push_str(
            "… The rest was cut. Pass an element's ref to read that part, or use \
browser_evaluate.\n",
        );
    }
    Some(out)
}

impl<F: FnMut(Element) -> u64> Writer<'_, F> {
    fn line(&mut self, indent: usize, text: &str) {
        let chars = indent * 2 + 3 + text.chars().count();
        if self.cut || self.chars + chars > MAX_CHARS {
            self.cut = true;
            return;
        }
        self.chars += chars;
        self.out.push_str(&"  ".repeat(indent));
        self.out.push_str("- ");
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn document(&mut self, ix: usize, indent: usize) {
        if let Some(root) = self.documents[ix].0.nodes.first() {
            self.node(ix, root, "", indent, 0);
        }
    }

    /// Writes `node` and what is in it. `around` is the name of the element
    /// it is in, which needn't be said again as its text.
    fn node(&mut self, ix: usize, node: &Value, around: &str, indent: usize, depth: usize) {
        if self.cut || depth > MAX_DEPTH {
            return;
        }
        let role = node["role"]["value"].as_str().unwrap_or_default();
        let name = node["name"]["value"].as_str().unwrap_or_default().trim();
        if matches!(role, "InlineTextBox" | "LineBreak" | "ListMarker") {
            return;
        }
        if role == "StaticText" {
            if !name.is_empty() && name != around.trim() && node["ignored"] != true {
                self.line(indent, &format!("text {}", quote(name)));
            }
            return;
        }
        let silent = node["ignored"] == true
            || matches!(role, "" | "none" | "presentation")
            || (role == "generic" && name.is_empty());
        let element = node["backendDOMNodeId"].as_i64().map(|node| Element {
            session: self.documents[ix].0.session.clone(),
            node,
        });
        let (around, indent) = if silent {
            (around, indent)
        } else {
            let text = self.describe(node, role, name, element.clone());
            self.line(indent, &text);
            (name, indent + 1)
        };
        let children: Vec<&Value> = node["childIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| self.documents[ix].1.get(id.as_str()?).copied())
            .collect();
        for child in children {
            self.node(ix, child, around, indent, depth + 1);
        }
        if let Some(element) = element
            && let Some(inner) = self
                .documents
                .iter()
                .position(|(document, _)| document.owner.as_ref() == Some(&element))
        {
            self.document(inner, indent);
        }
    }

    fn describe(
        &mut self,
        node: &Value,
        role: &str,
        name: &str,
        element: Option<Element>,
    ) -> String {
        let mut text = if role == "RootWebArea" {
            "document".to_string()
        } else {
            role.to_string()
        };
        if !name.is_empty() {
            text.push_str(&format!(" {}", quote(name)));
        }
        if let Some(element) = element {
            text.push_str(&format!(" [ref=e{}]", (self.reference)(element)));
        }
        let value = &node["value"]["value"];
        match value.as_str() {
            Some(value) if !value.is_empty() => text.push_str(&format!(" value={}", quote(value))),
            None if !value.is_null() => text.push_str(&format!(" value={value}")),
            _ => {}
        }
        if let Some(description) = node["description"]["value"].as_str()
            && !description.is_empty()
            && description != name
        {
            text.push_str(&format!(" description={}", quote(description)));
        }
        for property in node["properties"].as_array().into_iter().flatten() {
            let value = &property["value"]["value"];
            let Some(name) = property["name"].as_str() else {
                continue;
            };
            match name {
                "disabled" | "focused" | "selected" | "required" | "readonly" | "modal"
                    if *value == true =>
                {
                    text.push_str(&format!(" {name}"));
                }
                // What can be off is worth saying.
                "checked" | "pressed" | "expanded" => {
                    let value = value
                        .as_str()
                        .map_or_else(|| value.to_string(), str::to_string);
                    text.push_str(&format!(" {name}={value}"));
                }
                "invalid" if !matches!(value.as_str(), None | Some("false")) => {
                    text.push_str(" invalid");
                }
                "level" => text.push_str(&format!(" level={value}")),
                "url" if role == "link" => {
                    text.push_str(&format!(
                        " url={}",
                        shorten(value.as_str().unwrap_or_default(), 300)
                    ));
                }
                _ => {}
            }
        }
        text
    }
}

fn quote(text: &str) -> String {
    Value::from(shorten(text, MAX_TEXT_CHARS)).to_string()
}
