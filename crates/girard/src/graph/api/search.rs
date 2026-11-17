//! Microsoft Search (`/search/query`): one query across mail, chats,
//! events and files, each kind searched as Graph allows them together.

use serde_json::{Value, json};

use super::{CHAT_READ, FILES_ALL, MAIL_READ, arg_str, strings};
use crate::graph::client::{self, Request, json};
use crate::graph::text::{cap, html_to_text};

/// The kinds `m365_search` takes, in the groups Graph lets one request
/// search together.
const GROUPS: [&[&str]; 3] = [
    &["message", "chatMessage"],
    &["event"],
    &["driveItem", "listItem"],
];

/// The permissions any one of which lets Microsoft Search search `kind`.
pub(super) fn kind_needs(kind: &str) -> &'static [&'static str] {
    match kind {
        "message" => MAIL_READ,
        "chatMessage" => CHAT_READ,
        "event" => &["Calendars.Read", "Calendars.ReadWrite"],
        _ => FILES_ALL,
    }
}

/// Of `wanted` (every kind when empty), the groups of kinds to search that
/// `allowed` lets through, and the kinds it doesn't.
fn plan(
    wanted: &[String],
    allowed: impl Fn(&str) -> bool,
) -> (Vec<Vec<&'static str>>, Vec<&'static str>) {
    let mut skipped = Vec::new();
    let groups = GROUPS
        .iter()
        .map(|group| {
            group
                .iter()
                .copied()
                .filter(|k| wanted.is_empty() || wanted.iter().any(|w| w == k))
                .filter(|k| {
                    let ok = allowed(k);
                    if !ok {
                        skipped.push(*k);
                    }
                    ok
                })
                .collect::<Vec<_>>()
        })
        .filter(|kinds| !kinds.is_empty())
        .collect();
    (groups, skipped)
}

pub(super) async fn run(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "m365_search" => {
            let query = arg_str(args, "query")?;
            let wanted = strings(args, "types");
            let size = args
                .get("top")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .clamp(1, 25);
            let (groups, skipped) = plan(&wanted, |kind| client::allows(kind_needs(kind)));
            if groups.is_empty() && !skipped.is_empty() {
                return Err(format!(
                    "The user's Microsoft 365 app isn't approved for searching {}.",
                    skipped.join(", ")
                ));
            }
            // The kinds Graph won't search together go out at once.
            let found = futures::future::join_all(
                groups.iter().map(|kinds| query_kinds(&query, kinds, size)),
            )
            .await;
            let mut hits = Vec::new();
            let mut errors = Vec::new();
            for (kinds, found) in groups.iter().zip(found) {
                match found {
                    Ok(found) => hits.extend(found),
                    Err(error) => errors.push(format!("{}: {error}", kinds.join(", "))),
                }
            }
            let mut answer = json!({ "count": hits.len(), "hits": hits });
            if !errors.is_empty() {
                answer["errors"] = errors.into();
            }
            if !skipped.is_empty() {
                answer["not_searched"] = json!({
                    "kinds": skipped,
                    "why": "The user's Microsoft 365 app isn't approved for them.",
                });
            }
            Ok(answer)
        }
        _ => Err(format!("Unknown search tool: {name}")),
    }
}

/// Searches `kinds` for `query`; also used by `search_files`.
pub(super) async fn query_kinds(
    query: &str,
    kinds: &[&str],
    size: u64,
) -> Result<Vec<Value>, String> {
    let body = json!({
        "requests": [{
            "entityTypes": kinds,
            "query": { "queryString": query },
            "from": 0,
            "size": size,
        }],
    });
    let value = json(Request::post("search/query", body)).await?;
    Ok(value["value"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|set| set["hitsContainers"].as_array().into_iter().flatten())
        .flat_map(|c| c["hits"].as_array().into_iter().flatten())
        .map(hit)
        .collect())
}

fn hit(hit: &Value) -> Value {
    let r = &hit["resource"];
    let kind = r["@odata.type"]
        .as_str()
        .unwrap_or("")
        .trim_start_matches("#microsoft.graph.")
        .to_string();
    let summary = cap(&html_to_text(hit["summary"].as_str().unwrap_or("")), 400);
    let mut out = json!({ "kind": kind, "id": r["id"], "summary": summary });
    let mut set = |key: &str, value: &Value| {
        if !value.is_null() && value != "" {
            out[key] = value.clone();
        }
    };
    set("title", &r["subject"]);
    set("title", &r["name"]);
    set("webLink", &r["webLink"]);
    set("webLink", &r["webUrl"]);
    set("from", &r["from"]["emailAddress"]["name"]);
    set("received", &r["receivedDateTime"]);
    set("start", &r["start"]["dateTime"]);
    set("lastModified", &r["lastModifiedDateTime"]);
    set("driveId", &r["parentReference"]["driveId"]);
    set("chatId", &r["chatId"]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn searches_only_the_kinds_the_app_allows() {
        let granted: std::collections::BTreeSet<String> =
            ["Mail.Read".to_string(), "Chat.Read".into()].into();
        let allowed = |kind: &str| super::super::allows(kind_needs(kind), Some(&granted));
        let (groups, skipped) = plan(&[], allowed);
        assert_eq!(groups, vec![vec!["message", "chatMessage"]]);
        assert_eq!(skipped, ["event", "driveItem", "listItem"]);
        let (groups, skipped) = plan(&["event".to_string()], allowed);
        assert!(groups.is_empty());
        assert_eq!(skipped, ["event"]);
        // m365_search is offered whenever any kind can be searched.
        for kind in GROUPS.concat() {
            for need in kind_needs(kind) {
                assert!(super::super::SEARCH.contains(need), "{need}");
            }
        }
    }
}
