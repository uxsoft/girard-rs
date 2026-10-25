//! DuckDuckGo's script-free results page, which answers plain HTTP.

use anyhow::{Result, bail};
use scraper::{ElementRef, Html, Selector};

use crate::SearchResult;

const ENDPOINT: &str = "https://html.duckduckgo.com/html/";
/// The page serves bots a challenge; a browser's agent gets results.
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
(KHTML, like Gecko) Chrome/130.0 Safari/537.36";

const REFUSED: &str = "DuckDuckGo refused the search (rate limit or bot check). Try again in a \
minute, or switch Web Search to Serper in Girard's settings.";

pub(crate) async fn search(client: &reqwest::Client, query: &str) -> Result<Vec<SearchResult>> {
    let resp = client
        .get(ENDPOINT)
        .query(&[("q", query)])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT_LANGUAGE, "en")
        .send()
        .await?;
    // A challenge comes back as 202 Accepted.
    if resp.status() == reqwest::StatusCode::ACCEPTED {
        bail!(REFUSED);
    }
    if !resp.status().is_success() {
        bail!("DuckDuckGo answered {}.", resp.status());
    }
    parse(&resp.text().await?)
}

/// The organic results of a results page, ads left out.
pub(crate) fn parse(html: &str) -> Result<Vec<SearchResult>> {
    let doc = Html::parse_document(html);
    let result = Selector::parse("div.result").expect("selector");
    let title = Selector::parse("a.result__a").expect("selector");
    let snippet = Selector::parse(".result__snippet").expect("selector");
    let results: Vec<SearchResult> = doc
        .select(&result)
        .filter(|r| !r.value().classes().any(|c| c == "result--ad"))
        .filter_map(|r| {
            let link = r.select(&title).next()?;
            let url = target(link.value().attr("href")?)?;
            Some(SearchResult {
                title: text(link),
                url,
                snippet: r.select(&snippet).next().map(text).unwrap_or_default(),
            })
        })
        .collect();
    if results.is_empty() && html.contains("anomaly") {
        bail!(REFUSED);
    }
    Ok(results)
}

fn text(el: ElementRef) -> String {
    el.text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where a result link really goes: DuckDuckGo wraps it in a `/l/?uddg=`
/// redirect, and ads go through `y.js`.
fn target(href: &str) -> Option<String> {
    let absolute = if href.starts_with("//") {
        format!("https:{href}")
    } else {
        href.to_string()
    };
    let url = url::Url::parse(&absolute).ok()?;
    let host = url.host_str().unwrap_or_default();
    if host.ends_with("duckduckgo.com") {
        if url.path() == "/y.js" {
            return None;
        }
        return url
            .query_pairs()
            .find(|(k, _)| k == "uddg")
            .map(|(_, v)| v.into_owned());
    }
    matches!(url.scheme(), "http" | "https").then_some(absolute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_organic_results_and_skips_ads() {
        let results = parse(include_str!("../tests/fixtures/duckduckgo.html")).unwrap();
        assert_eq!(results.len(), 3, "{results:?}");
        assert_eq!(results[0].title, "axum - Rust - Docs.rs");
        assert_eq!(results[0].url, "https://docs.rs/axum/latest/axum/");
        assert_eq!(
            results[0].snippet,
            "axum is an HTTP routing and request-handling library that focuses on ergonomics and \
modularity."
        );
        assert_eq!(results[1].url, "https://github.com/tokio-rs/axum");
        assert!(results.iter().all(|r| !r.title.contains("Sponsored")));
    }

    #[test]
    fn a_challenge_is_an_error() {
        let err = parse(include_str!("../tests/fixtures/duckduckgo_anomaly.html")).unwrap_err();
        assert!(err.to_string().contains("refused"), "{err}");
    }

    #[test]
    fn no_results_is_empty() {
        let html = r#"<html><body><div class="no-results">No results.</div></body></html>"#;
        assert!(parse(html).unwrap().is_empty());
    }

    #[test]
    fn resolves_links() {
        assert_eq!(
            target("//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa%3Fb%3D1&rut=x")
                .as_deref(),
            Some("https://example.com/a?b=1")
        );
        assert_eq!(target("https://duckduckgo.com/y.js?ad_domain=x"), None);
        assert_eq!(
            target("https://example.com/page").as_deref(),
            Some("https://example.com/page")
        );
        assert_eq!(target("javascript:void(0)"), None);
    }
}
