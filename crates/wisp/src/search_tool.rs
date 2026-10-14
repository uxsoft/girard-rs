//! The `web_search` tool: which provider searches go to, kept in its own
//! file like the Wisp tools, and the Serper API key, kept in the keychain.

use std::sync::OnceLock;

use futures::{FutureExt as _, future::BoxFuture};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use web_search::Provider;

const FILE: &str = "web_search.json";
const KEY_ACCOUNT: &str = "api_key";

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    provider: Provider,
}

#[derive(Default)]
struct SearchSettings {
    provider: Provider,
}
impl Global for SearchSettings {}

fn parse(bytes: &[u8]) -> Provider {
    serde_json::from_slice::<Saved>(bytes)
        .unwrap_or_default()
        .provider
}

pub fn init(cx: &mut App) {
    let provider = std::fs::read(crate::store::data_dir().join(FILE))
        .map(|bytes| parse(&bytes))
        .unwrap_or_default();
    cx.set_global(SearchSettings { provider });
}

/// Where searches go.
pub fn provider(cx: &App) -> Provider {
    cx.try_global::<SearchSettings>()
        .map(|s| s.provider)
        .unwrap_or_default()
}

pub fn set_provider(provider: Provider, window: &mut Window, cx: &mut App) {
    cx.default_global::<SearchSettings>().provider = provider;
    let result = serde_json::to_vec_pretty(&Saved { provider })
        .map_err(anyhow::Error::from)
        .and_then(|bytes| crate::store::write_atomic(&crate::store::data_dir().join(FILE), &bytes));
    if let Err(err) = result {
        tracing::warn!("saving the web search provider: {err:#}");
        window.push_notification(
            "Couldn't save the web search provider. The change applies until restart.",
            cx,
        );
    }
}

fn key_service(provider: Provider) -> String {
    format!("{}web_search.{}", secrets::SERVICE_PREFIX, provider.id())
}

/// `provider`'s API key. Blocks on the keychain; keep it off the UI thread.
pub fn load_key(provider: Provider) -> anyhow::Result<Option<String>> {
    secrets::load(&key_service(provider), KEY_ACCOUNT)
}

/// Blocks on the keychain; keep it off the UI thread.
pub fn save_key(provider: Provider, key: &str) -> anyhow::Result<()> {
    secrets::save(&key_service(provider), KEY_ACCOUNT, key)
}

/// Blocks on the keychain; keep it off the UI thread.
pub fn clear_key(provider: Provider) -> anyhow::Result<()> {
    secrets::clear(&key_service(provider), KEY_ACCOUNT)
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_default()
    })
}

/// Answers a `web_search` call: the results, or what went wrong, written
/// for the agent.
pub fn search_call(
    provider: Provider,
    query: String,
    max_results: usize,
) -> BoxFuture<'static, Result<Value, String>> {
    crate::runtime::on_tokio(async move {
        let key = if provider.needs_key() {
            let key = tokio::task::spawn_blocking(move || load_key(provider)).await??;
            match key.filter(|k| !k.trim().is_empty()) {
                Some(key) => Some(key),
                None => anyhow::bail!(
                    "{} is selected for web search but has no API key. Add one in Settings → \
Wisp tools → Web Search.",
                    provider.name()
                ),
            }
        } else {
            None
        };
        let results =
            web_search::search(provider, client(), &query, max_results, key.as_deref()).await?;
        Ok(json!({
            "provider": provider.name(),
            "query": query,
            "results": results,
        }))
    })
    .map(|result| result.map_err(|e| format!("{e:#}")))
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::{Provider, parse, search_call};

    #[test]
    #[ignore = "searches DuckDuckGo over the network"]
    fn live_search_call() {
        let value =
            futures::executor::block_on(search_call(Provider::DuckDuckGo, "rust axum".into(), 3))
                .unwrap();
        assert_eq!(value["provider"], "DuckDuckGo");
        assert_eq!(value["results"].as_array().unwrap().len(), 3, "{value}");
    }

    #[test]
    fn reads_the_saved_provider() {
        assert_eq!(parse(br#"{ "provider": "serper" }"#), Provider::Serper);
        assert_eq!(parse(br#"{ "provider": "gone" }"#), Provider::DuckDuckGo);
        assert_eq!(parse(b"{}"), Provider::DuckDuckGo);
        assert_eq!(parse(b"not json"), Provider::DuckDuckGo);
    }
}
