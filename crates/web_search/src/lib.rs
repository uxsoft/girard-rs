//! Web search for agents whose harness can't search on its own: those that
//! reach their model through Girard's gateway, whose upstreams don't run
//! Anthropic's or OpenAI's server-side search tools.
//!
//! Each [`Provider`] is a module turning a query into [`SearchResult`]s;
//! adding one is a module and a variant.

use anyhow::Result;
use serde::{Deserialize, Serialize};

mod duckduckgo;
mod serper;

/// Most results a search returns.
pub const MAX_RESULTS: usize = 20;
/// Results a search returns when the caller doesn't say.
pub const DEFAULT_RESULTS: usize = 10;

/// One hit: the page and what the engine says about it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

/// Where searches go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// DuckDuckGo's HTML page; needs nothing.
    #[default]
    DuckDuckGo,
    /// Google results through serper.dev; needs an API key.
    Serper,
}

impl Provider {
    pub const ALL: [Provider; 2] = [Self::DuckDuckGo, Self::Serper];

    pub fn id(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Serper => "serper",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Serper => "Serper (Google)",
        }
    }

    pub fn needs_key(self) -> bool {
        matches!(self, Self::Serper)
    }
}

/// Searches `provider` for `query`, returning at most `max_results` hits
/// (clamped to 1..=[`MAX_RESULTS`]). `key` is the provider's API key, for
/// those that need one.
pub async fn search(
    provider: Provider,
    client: &reqwest::Client,
    query: &str,
    max_results: usize,
    key: Option<&str>,
) -> Result<Vec<SearchResult>> {
    let max_results = max_results.clamp(1, MAX_RESULTS);
    let mut results = match provider {
        Provider::DuckDuckGo => duckduckgo::search(client, query).await?,
        Provider::Serper => {
            let key = key.ok_or_else(|| anyhow::anyhow!("Serper needs an API key."))?;
            serper::search(client, query, max_results, key).await?
        }
    };
    results.truncate(max_results);
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_ids_round_trip_through_serde() {
        for provider in Provider::ALL {
            let json = serde_json::to_string(&provider).unwrap();
            assert_eq!(json, format!("\"{}\"", provider.id()));
            assert_eq!(serde_json::from_str::<Provider>(&json).unwrap(), provider);
        }
        assert_eq!(Provider::default(), Provider::DuckDuckGo);
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap()
    }

    #[tokio::test]
    #[ignore = "searches DuckDuckGo over the network"]
    async fn live_duckduckgo() {
        let results = search(Provider::DuckDuckGo, &client(), "rust axum", 5, None)
            .await
            .unwrap();
        assert!(!results.is_empty() && results.len() <= 5, "{results:?}");
        assert!(results.iter().all(|r| r.url.starts_with("http")));
    }

    #[tokio::test]
    #[ignore = "searches Serper over the network; needs SERPER_API_KEY"]
    async fn live_serper() {
        let Ok(key) = std::env::var("SERPER_API_KEY") else {
            eprintln!("SERPER_API_KEY is not set; skipping");
            return;
        };
        let results = search(Provider::Serper, &client(), "rust axum", 5, Some(&key))
            .await
            .unwrap();
        assert!(!results.is_empty() && results.len() <= 5, "{results:?}");
    }
}
