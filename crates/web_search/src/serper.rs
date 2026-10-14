//! Google results through serper.dev's search API.

use anyhow::{Result, bail};
use serde_json::{Value, json};

use crate::SearchResult;

const ENDPOINT: &str = "https://google.serper.dev/search";

pub(crate) async fn search(
    client: &reqwest::Client,
    query: &str,
    max_results: usize,
    key: &str,
) -> Result<Vec<SearchResult>> {
    let resp = client
        .post(ENDPOINT)
        .header("X-API-KEY", key)
        .json(&json!({ "q": query, "num": max_results }))
        .send()
        .await?;
    let status = resp.status();
    if matches!(status.as_u16(), 401 | 403) {
        bail!("Serper rejected the API key.");
    }
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["message"].as_str().map(str::to_string))
            .unwrap_or(text);
        bail!("Serper answered {status}: {message}");
    }
    Ok(parse(&resp.json().await?))
}

/// The answer box, if any, then the organic results.
pub(crate) fn parse(body: &Value) -> Vec<SearchResult> {
    let str_of = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
    let answer = &body["answerBox"];
    let answer = answer.is_object().then(|| {
        let text = answer["answer"]
            .as_str()
            .or_else(|| answer["snippet"].as_str())
            .unwrap_or_default();
        SearchResult {
            title: str_of(answer, "title"),
            url: str_of(answer, "link"),
            snippet: text.to_string(),
        }
    });
    let organic = body["organic"].as_array().into_iter().flatten().map(|r| {
        let mut snippet = str_of(r, "snippet");
        if let Some(date) = r["date"].as_str() {
            snippet = format!("{date} — {snippet}");
        }
        SearchResult {
            title: str_of(r, "title"),
            url: str_of(r, "link"),
            snippet,
        }
    });
    answer
        .into_iter()
        .filter(|a| !a.snippet.is_empty())
        .chain(organic)
        .filter(|r| !r.url.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_answer_box_and_organic_results() {
        let body: Value =
            serde_json::from_str(include_str!("../tests/fixtures/serper.json")).unwrap();
        let results = parse(&body);
        assert_eq!(results.len(), 3, "{results:?}");
        assert_eq!(results[0].url, "https://www.rust-lang.org/");
        assert!(results[0].snippet.starts_with("Rust is a"));
        assert_eq!(results[1].title, "axum - Rust - Docs.rs");
        assert_eq!(results[1].url, "https://docs.rs/axum/latest/axum/");
        assert!(results[2].snippet.starts_with("Jul 1, 2026 — "));
    }

    #[test]
    fn tolerates_an_empty_body() {
        assert!(parse(&json!({})).is_empty());
    }
}
