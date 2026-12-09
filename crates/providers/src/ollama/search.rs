//! Finding models to download: ollama.com's search page (it has no search
//! API), sizes from Ollama's registry, and a bundled list for when neither
//! answers.

use std::time::Duration;

use anyhow::{Result, bail};
use scraper::{ElementRef, Html, Selector};
use serde::Deserialize;
use serde_json::Value;

const SEARCH_URL: &str = "https://ollama.com/search";
const REGISTRY: &str = "https://registry.ollama.ai/v2";
const TIMEOUT: Duration = Duration::from_secs(15);

/// A model family in Ollama's library.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LibraryModel {
    /// e.g. `qwen3-coder`.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `tools`, `thinking`, `vision`, ...
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Tags with sizes, smallest first: `8b`, `14b`, ...
    #[serde(default)]
    pub tags: Vec<LibraryTag>,
}

impl LibraryModel {
    pub fn has(&self, capability: &str) -> bool {
        self.capabilities.iter().any(|c| c == capability)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct LibraryTag {
    pub tag: String,
    /// Download size in bytes, once known.
    #[serde(default)]
    pub size: Option<u64>,
}

/// What a search found, and whether it came from the bundled list because
/// ollama.com couldn't be searched.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub models: Vec<LibraryModel>,
    pub offline: bool,
}

/// Tool-capable models matching `query` on ollama.com, or from the bundled
/// list when ollama.com can't be searched. Sizes aren't filled in; see
/// [`tag_size`].
pub async fn search(query: &str) -> SearchResults {
    let client = agent_core::http::builder()
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default();
    match search_online(&client, query).await {
        Ok(models) => SearchResults {
            models,
            offline: false,
        },
        Err(error) => {
            tracing::info!("searching ollama.com failed, using the bundled list: {error:#}");
            SearchResults {
                models: search_catalog(query),
                offline: true,
            }
        }
    }
}

async fn search_online(client: &reqwest::Client, query: &str) -> Result<Vec<LibraryModel>> {
    let resp = client
        .get(SEARCH_URL)
        .query(&[("q", query.trim()), ("c", "tools")])
        .send()
        .await?;
    if !resp.status().is_success() {
        bail!("ollama.com answered {}", resp.status());
    }
    parse_search(&resp.text().await?)
}

/// The results on a search page. An empty page is a real "no matches"; a
/// page without the results list means the page changed, which counts as
/// a failure so the bundled list is used instead.
pub(crate) fn parse_search(html: &str) -> Result<Vec<LibraryModel>> {
    let doc = Html::parse_document(html);
    let link = Selector::parse(r#"a[href^="/library/"]"#).expect("selector");
    let title = Selector::parse("h2").expect("selector");
    let paragraph = Selector::parse("p").expect("selector");
    let span = Selector::parse("span").expect("selector");
    let count = Selector::parse("[data-result-count]").expect("selector");
    let mut models = Vec::new();
    for a in doc.select(&link) {
        let Some(name) = a
            .value()
            .attr("href")
            .and_then(|h| h.strip_prefix("/library/"))
            .filter(|n| !n.is_empty() && !n.contains('/'))
        else {
            continue;
        };
        if a.select(&title).next().is_none() {
            continue;
        }
        let mut capabilities = Vec::new();
        let mut tags = Vec::new();
        for s in a.select(&span) {
            let text = text(s);
            let attr = |n: &str| s.value().attr(n).is_some();
            if attr("x-test-capability") || is_capability(&text) {
                if !capabilities.contains(&text) {
                    capabilities.push(text);
                }
            } else if (attr("x-test-size") || is_size_tag(&text))
                && !tags.iter().any(|t: &LibraryTag| t.tag == text)
            {
                tags.push(LibraryTag {
                    tag: text,
                    size: None,
                });
            }
        }
        // Cloud-only models run on ollama.com, not on this computer.
        if tags.is_empty() && capabilities.iter().any(|c| c == "cloud") {
            continue;
        }
        capabilities.retain(|c| c != "cloud");
        // A model listed without sizes still has its default tag.
        if tags.is_empty() {
            tags.push(LibraryTag {
                tag: "latest".into(),
                size: None,
            });
        }
        models.push(LibraryModel {
            name: name.to_string(),
            description: a.select(&paragraph).next().map(text).unwrap_or_default(),
            capabilities,
            tags,
        });
    }
    if models.is_empty() && doc.select(&count).next().is_none() {
        bail!("ollama.com's search page has changed; no results list found");
    }
    Ok(models)
}

fn text(e: ElementRef) -> String {
    e.text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_capability(s: &str) -> bool {
    matches!(
        s,
        "tools" | "thinking" | "vision" | "embedding" | "audio" | "cloud"
    )
}

/// `8b`, `0.6b`, `270m`, `e4b`, `16x17b`: size tags, always lower case (a
/// download count reads `8.7M`).
fn is_size_tag(s: &str) -> bool {
    let Some(body) = s.strip_suffix('b').or_else(|| s.strip_suffix('m')) else {
        return false;
    };
    let body = body.strip_prefix('e').unwrap_or(body);
    !body.is_empty()
        && body.chars().next().is_some_and(|c| c.is_ascii_digit())
        && body
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == 'x')
}

/// The download size of `name:tag`: the sum of its layers in Ollama's
/// registry. Only library models (no namespace) are looked up.
pub async fn tag_size(name: &str, tag: &str) -> Result<u64> {
    if name.contains('/') {
        bail!("only library models have a known size");
    }
    let client = agent_core::http::builder()
        .timeout(TIMEOUT)
        .build()
        .unwrap_or_default();
    let v: Value = client
        .get(format!("{REGISTRY}/library/{name}/manifests/{tag}"))
        .header(
            reqwest::header::ACCEPT,
            "application/vnd.docker.distribution.manifest.v2+json",
        )
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    manifest_size(&v)
}

pub(crate) fn manifest_size(v: &Value) -> Result<u64> {
    let Some(layers) = v["layers"].as_array() else {
        bail!("the manifest lists no layers");
    };
    Ok(layers.iter().filter_map(|l| l["size"].as_u64()).sum())
}

/// The bundled list: tool-capable models for agents, with their sizes.
pub fn catalog() -> Vec<LibraryModel> {
    serde_json::from_str(include_str!("catalog.json")).expect("bundled catalog")
}

/// Models in the bundled list whose name or description has every word of
/// `query`; all of them for an empty query.
pub(crate) fn search_catalog(query: &str) -> Vec<LibraryModel> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    catalog()
        .into_iter()
        .filter(|m| {
            let hay = format!("{} {}", m.name, m.description).to_lowercase();
            words.iter().all(|w| hay.contains(w))
        })
        .collect()
}

/// Splits what the user typed into a model and tag to pull, when it names
/// one exactly (`qwen3:8b`, `user/model:tag`).
pub fn exact_name(query: &str) -> Option<(String, String)> {
    let q = query.trim();
    if q.is_empty() || q.contains(char::is_whitespace) {
        return None;
    }
    let (name, tag) = q.rsplit_once(':')?;
    let valid = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/'))
    };
    (valid(name) && valid(tag) && !tag.contains('/')).then(|| (name.into(), tag.into()))
}
