//! Where the icon picker's suggestions come from: icon files already in a
//! project's folder, an open icon library searched with keywords the model
//! picks, and icons the model draws. All of it runs on the tokio runtime.
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use serde_json::{Value, json};

use crate::{agents::Icon, provider_hub::UtilityEndpoint};

/// Icons found in a project folder, at most.
pub const MAX_FOUND: usize = 6;
/// Library icons shown, at most.
pub const MAX_LIBRARY: usize = 12;
/// Icons drawn per request.
pub const DRAWN: usize = 3;
/// Monochrome library icons are fetched in this gray, which reads on both
/// the light and the dark background. Multicolour sets ignore it.
const LIBRARY_GRAY: &str = "#8C8C8C";
const ICONIFY: &str = "https://api.iconify.design";
/// Entries a folder scan looks at before giving up, so a huge tree stays quick.
const SCAN_BUDGET: usize = 20_000;

/// An icon file found in a project folder.
#[derive(Clone, Debug)]
pub struct Found {
    /// Relative to the folder.
    pub path: PathBuf,
    pub icon: Icon,
}

/// How likely a file named `stem` is the project's own icon: 0 is a sure
/// one (`logo`, `icon`, `favicon`, `app-icon`, also with a size like
/// `icon-512` or `logo@2x`), 1 a likely one (`logo-dark`, `favicon-32`,
/// `brand`), `None` anything else.
fn rank_stem(stem: &str) -> Option<u8> {
    let stem = stem.to_ascii_lowercase();
    let base = stem.split('@').next().unwrap_or_default();
    let trimmed =
        base.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, 'x' | '-' | '_' | '.'));
    const SURE: &[&str] = &["logo", "icon", "favicon", "appicon", "app-icon", "app_icon"];
    if SURE.contains(&trimmed) {
        return Some(0);
    }
    const LIKELY: &[&str] = &["logo", "favicon"];
    const STARTS: &[&str] = &[
        "app-icon", "app_icon", "appicon", "brand", "logomark", "icon-app",
    ];
    if LIKELY.iter().any(|w| stem.contains(w)) || STARTS.iter().any(|w| stem.starts_with(w)) {
        return Some(1);
    }
    None
}

/// The project's own icons in `root`: SVG and PNG files named like a logo,
/// icon or favicon, best first. Ignored files (`.gitignore`), `.git`,
/// `target` and `node_modules` are skipped.
pub fn scan_folder(root: &Path) -> Vec<Found> {
    let walk = ignore::WalkBuilder::new(root)
        .max_depth(Some(5))
        .hidden(false)
        .filter_entry(|e| {
            !matches!(
                e.file_name().to_str(),
                Some(".git" | "target" | "node_modules" | ".girard")
            )
        })
        .build();
    let mut candidates: Vec<((u8, usize, u8, PathBuf), PathBuf)> = Vec::new();
    for entry in walk.take(SCAN_BUDGET).flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let path = entry.path();
        let kind = match path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("svg") => 0,
            Some("png") => 1,
            _ => continue,
        };
        let Some(rank) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(rank_stem)
        else {
            continue;
        };
        let rel = path.strip_prefix(root).unwrap_or(path).to_path_buf();
        let depth = rel.components().count();
        candidates.push(((rank, depth, kind, rel.clone()), path.to_path_buf()));
    }
    candidates.sort();
    let mut found: Vec<Found> = Vec::new();
    for ((.., rel), path) in candidates {
        if found.len() == MAX_FOUND {
            break;
        }
        let Ok(icon) = Icon::read(&path) else {
            continue;
        };
        if found.iter().any(|f| f.icon == icon) {
            continue;
        }
        found.push(Found { path: rel, icon });
    }
    found
}

/// The start of `root`'s README, for telling the model what the project is.
pub fn readme(root: &Path, max_chars: usize) -> Option<String> {
    let entries = std::fs::read_dir(root).ok()?;
    let path = entries.flatten().map(|e| e.path()).find(|p| {
        p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().starts_with("readme"))
    })?;
    let text = std::fs::read_to_string(path).ok()?;
    Some(text.chars().take(max_chars).collect())
}

/// Asks the model behind `ep` one question and returns its answer's text.
async fn chat(
    ep: &UtilityEndpoint,
    system: &str,
    user: &str,
    max_tokens: u32,
    timeout: Duration,
) -> Result<String> {
    let body = json!({
        "model": ep.model,
        "max_tokens": max_tokens,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
    });
    let send = async {
        let resp = agent_core::http::streaming_client()
            .post(format!("{}/chat/completions", ep.base_url))
            .bearer_auth(&ep.api_key)
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        let text = resp.text().await?;
        if !status.is_success() {
            bail!("{status}: {}", crate::text::truncate(&text, 300));
        }
        let v: Value = serde_json::from_str(&text).context("reading the answer")?;
        Ok(v["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or_default()
            .to_string())
    };
    tokio::time::timeout(timeout, send)
        .await
        .map_err(|_| anyhow::anyhow!("the model took longer than {}s", timeout.as_secs()))?
}

/// The JSON object in a model's answer, which may come fenced or with words
/// around it.
fn json_object(answer: &str) -> Result<Value> {
    let start = answer.find('{').context("no JSON in the answer")?;
    let end = answer.rfind('}').context("no JSON in the answer")?;
    serde_json::from_str(&answer[start..=end]).context("unreadable JSON in the answer")
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

const KEYWORDS_PROMPT: &str = "You choose search keywords for an open icon library (Iconify). \
Reply with JSON only: {\"keywords\": [\"...\"]} holding 6 short, generic English words or \
two-word phrases naming concrete things an icon could show to stand for the subject. \
No brand, product or person names.";

/// Generic keywords to search the icon library with, for `context`.
pub async fn suggest_keywords(ep: &UtilityEndpoint, context: &str) -> Result<Vec<String>> {
    let answer = chat(ep, KEYWORDS_PROMPT, context, 300, Duration::from_secs(20)).await?;
    parse_keywords(&answer)
}

fn parse_keywords(answer: &str) -> Result<Vec<String>> {
    let mut keywords: Vec<String> = Vec::new();
    for keyword in strings(&json_object(answer)?, "keywords") {
        if !keywords.iter().any(|k| k.eq_ignore_ascii_case(&keyword)) {
            keywords.push(keyword);
        }
    }
    keywords.truncate(8);
    if keywords.is_empty() {
        bail!("the model suggested no keywords");
    }
    Ok(keywords)
}

fn draw_prompt(n: usize) -> String {
    format!(
        "You design small app icons as SVG. Reply with JSON only: {{\"svgs\": [\"<svg ...>\"]}} \
holding exactly {n} different icons for the subject. Each icon: \
xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" width=\"24\" height=\"24\"; a rounded \
square tile (rx 5 to 6) in one solid colour filling the view, and on it one simple, bold glyph \
in a contrasting colour, so it reads on light and dark backgrounds; flat, with no gradients, \
filters, text, images, scripts, styles or external references; at most 3 colours; under 2 KB."
    )
}

/// `n` icons the model draws for `context`; any that aren't valid SVG are
/// left out.
/// The SVG sources the model drew for `context`, not yet checked: render
/// them with [`valid_drawn`], off the IO threads.
pub async fn draw_icons(ep: &UtilityEndpoint, context: &str, n: usize) -> Result<Vec<String>> {
    let answer = chat(ep, &draw_prompt(n), context, 4000, Duration::from_secs(60)).await?;
    parse_drawn(&answer)
}

fn parse_drawn(answer: &str) -> Result<Vec<String>> {
    Ok(strings(&json_object(answer)?, "svgs")
        .into_iter()
        .filter(|svg| svg.starts_with("<svg") || svg.starts_with("<?xml"))
        .collect())
}

/// The drawn SVGs that render; blocking.
pub fn valid_drawn(svgs: Vec<String>) -> Result<Vec<Icon>> {
    let icons: Vec<Icon> = svgs
        .into_iter()
        .filter_map(|svg| Icon::from_bytes(svg.into_bytes()).ok())
        .filter(|icon| icon.kind == crate::agents::icons::IconKind::Svg)
        .collect();
    if icons.is_empty() {
        bail!("the model drew no usable icon");
    }
    Ok(icons)
}

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    agent_core::http::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default()
});

/// The icon names (`prefix:name`) in an Iconify search answer.
fn parse_search(v: &Value) -> Vec<String> {
    strings(v, "icons")
        .into_iter()
        .filter(|name| {
            name.split_once(':')
                .is_some_and(|(p, n)| !p.is_empty() && !n.is_empty())
        })
        .collect()
}

/// Takes names round-robin from each list, without repeats, up to `max`, so
/// every keyword gets its best matches in.
fn interleave(lists: Vec<Vec<String>>, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for list in &lists {
            if let Some(name) = list.get(i)
                && !out.contains(name)
            {
                out.push(name.clone());
                if out.len() == max {
                    return out;
                }
            }
        }
    }
    out
}

async fn search_one(keyword: &str) -> Result<Vec<String>> {
    let resp = CLIENT
        .get(format!("{ICONIFY}/search"))
        .query(&[("query", keyword), ("limit", "32")])
        .send()
        .await?
        .error_for_status()?;
    Ok(parse_search(&resp.json::<Value>().await?))
}

async fn fetch_svg(name: &str) -> Result<Vec<u8>> {
    let (prefix, icon) = name.split_once(':').context("not an icon name")?;
    let bytes = CLIENT
        .get(format!("{ICONIFY}/{prefix}/{icon}.svg"))
        .query(&[("height", "24"), ("color", LIBRARY_GRAY)])
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await?;
    Ok(bytes.to_vec())
}

/// Library icons for `keywords`, as `(prefix:name, SVG bytes)`, not yet
/// checked: render them with [`valid_library`], off the IO threads. Only the
/// keywords leave the computer.
pub async fn search_library(keywords: &[String]) -> Result<Vec<(String, Vec<u8>)>> {
    let results = futures::future::join_all(keywords.iter().map(|k| search_one(k))).await;
    let mut error = None;
    let lists = results
        .into_iter()
        .filter_map(|r| r.map_err(|e| error = Some(e)).ok())
        .collect::<Vec<_>>();
    // A few spare, for any that fail to load.
    let names = interleave(lists, MAX_LIBRARY + 4);
    if names.is_empty() {
        return match error {
            Some(err) => Err(err.context("searching the icon library")),
            None => Ok(Vec::new()),
        };
    }
    let icons = futures::future::join_all(names.iter().map(|n| fetch_svg(n))).await;
    Ok(names
        .into_iter()
        .zip(icons)
        .filter_map(|(name, bytes)| bytes.ok().map(|bytes| (name, bytes)))
        .collect())
}

/// The fetched library icons that render, at most [`MAX_LIBRARY`]; blocking.
pub fn valid_library(fetched: Vec<(String, Vec<u8>)>) -> Vec<(String, Icon)> {
    fetched
        .into_iter()
        .filter_map(|(name, bytes)| Icon::from_bytes(bytes).ok().map(|icon| (name, icon)))
        .take(MAX_LIBRARY)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" width="24" height="24"><rect width="24" height="24" rx="6" fill="#FFA500"/></svg>"##;

    #[test]
    fn ranks_icon_names() {
        assert_eq!(rank_stem("logo"), Some(0));
        assert_eq!(rank_stem("Icon"), Some(0));
        assert_eq!(rank_stem("icon-512x512"), Some(0));
        assert_eq!(rank_stem("logo@2x"), Some(0));
        assert_eq!(rank_stem("favicon-32"), Some(0));
        assert_eq!(rank_stem("app-icon"), Some(0));
        assert_eq!(rank_stem("logo-dark"), Some(1));
        assert_eq!(rank_stem("brand-mark"), Some(1));
        assert_eq!(rank_stem("arrow-left"), None);
        assert_eq!(rank_stem("close-icon"), None);
        assert_eq!(rank_stem("bookmark"), None);
    }

    #[test]
    fn scans_a_folder_for_its_icons() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let write = |rel: &str, bytes: &[u8]| {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        // `ignore` honours .gitignore only inside a repository.
        std::fs::create_dir(root.join(".git")).unwrap();
        write(".gitignore", b"dist/\n");
        write("docs/assets/logo.svg", SVG.as_bytes());
        write("logo-dark.svg", SVG.replace("FFA500", "000000").as_bytes());
        write("favicon.svg", SVG.replace("FFA500", "111111").as_bytes());
        write(
            "target/icon.svg",
            SVG.replace("FFA500", "222222").as_bytes(),
        );
        write("dist/icon.svg", SVG.replace("FFA500", "333333").as_bytes());
        write("arrow.svg", SVG.replace("FFA500", "444444").as_bytes());
        write("broken/icon.svg", b"not an svg");
        write(
            "big/logo.png",
            &vec![0u8; crate::agents::icons::MAX_PNG_BYTES + 1],
        );

        let found: Vec<String> = scan_folder(root)
            .into_iter()
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(
            found,
            ["favicon.svg", "docs/assets/logo.svg", "logo-dark.svg"]
        );
    }

    #[test]
    fn reads_keywords_from_a_fenced_answer() {
        let answer =
            "Sure:\n```json\n{\"keywords\": [\"robot\", \" wrench \", \"\", \"robot\"]}\n```";
        assert_eq!(parse_keywords(answer).unwrap(), ["robot", "wrench"]);
        assert!(parse_keywords("{\"keywords\": []}").is_err());
        assert!(parse_keywords("no json here").is_err());
    }

    #[test]
    fn keeps_only_valid_drawn_svgs() {
        let answer =
            json!({"svgs": [SVG, "<svg broken", "hello", SVG.replace("FFA500", "000000")]})
                .to_string();
        let svgs = parse_drawn(&answer).unwrap();
        assert_eq!(svgs.len(), 3);
        assert_eq!(valid_drawn(svgs).unwrap().len(), 2);
        assert!(valid_drawn(vec!["<svg broken".into()]).is_err());
    }

    #[test]
    fn reads_library_search_results() {
        let v = json!({"icons": ["mdi:robot", "lucide:bot", "bad", ":x", "tabler:"], "total": 5});
        assert_eq!(parse_search(&v), ["mdi:robot", "lucide:bot"]);
    }

    #[test]
    fn interleaves_keyword_results() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let lists = vec![s(&["a:1", "a:2", "a:3"]), s(&["b:1", "a:1"]), s(&[])];
        assert_eq!(interleave(lists.clone(), 10), ["a:1", "b:1", "a:2", "a:3"]);
        assert_eq!(interleave(lists, 2), ["a:1", "b:1"]);
    }
}
