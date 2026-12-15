//! What Copilot sessions spent, counted from their saved turns.

use super::*;

/// Copilot CLI's token use with the Copilot provider since `since`, from
/// the turn footers of Girard's transcripts.
pub fn copilot_tally(since: DateTime<Utc>) -> providers::api_cost::Tally {
    use providers::api_cost::{Tally, TokenCount};
    flush_session_saves();
    let mut tally = Tally::default();
    let Ok(entries) = std::fs::read_dir(sessions_dir()) else {
        return tally;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        // Only the turn footers count: a current meta file has them, or the
        // rest of the transcript is skipped rather than built.
        let record = match read_meta(&path) {
            Some(meta) => TallyRecord {
                harness: meta.record.setup.harness,
                provider: meta.record.setup.provider,
                model: meta.record.setup.model,
                items: meta
                    .digest
                    .results
                    .iter()
                    .map(|item| TallyItem(TallyTurn::of(item)))
                    .collect(),
            },
            None => {
                let Some(record) = std::fs::read(&path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<TallyRecord>(&bytes).ok())
                else {
                    continue;
                };
                record
            }
        };
        if record.provider != providers::COPILOT_ID || record.harness != HarnessKind::CopilotCli {
            continue;
        }
        let model = record.model.unwrap_or_else(|| "unknown".into());
        for TallyItem(turn) in record.items {
            if let Some(TallyTurn {
                input_tokens,
                output_tokens,
                cached_tokens,
                at: Some(at),
                model: turn_model,
            }) = turn
                && at >= since
            {
                tally.add(
                    turn_model.as_deref().unwrap_or(&model),
                    TokenCount {
                        input: input_tokens.saturating_sub(cached_tokens),
                        output: output_tokens,
                        cache_read: cached_tokens,
                        ..Default::default()
                    },
                );
            }
        }
    }
    tally
}

/// The parts of a [`SessionRecord`] [`copilot_tally`] reads.
#[derive(Deserialize)]
pub(super) struct TallyRecord {
    #[serde(default)]
    pub(super) harness: HarnessKind,
    pub(super) provider: String,
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) items: Vec<TallyItem>,
}

/// A [`ChatItem::Result`]'s token counts; `None` for any other item.
pub(super) struct TallyItem(Option<TallyTurn>);

#[derive(Deserialize)]
pub(super) struct TallyTurn {
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    #[serde(default)]
    pub(super) cached_tokens: u64,
    #[serde(default)]
    pub(super) at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub(super) model: Option<String>,
}

impl TallyTurn {
    pub(super) fn of(item: &ChatItem) -> Option<Self> {
        match item {
            ChatItem::Result {
                input_tokens,
                output_tokens,
                cached_tokens,
                at,
                model,
                ..
            } => Some(Self {
                input_tokens: *input_tokens,
                output_tokens: *output_tokens,
                cached_tokens: *cached_tokens,
                at: *at,
                model: model.clone(),
            }),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for TallyItem {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, Visitor};
        struct ItemVisitor;
        impl<'de> Visitor<'de> for ItemVisitor {
            type Value = TallyItem;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a transcript item")
            }
            // Variants without fields.
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<TallyItem, E> {
                Ok(TallyItem(None))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<TallyItem, A::Error> {
                let mut turn = None;
                while let Some(variant) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                    if variant == "Result" {
                        turn = Some(map.next_value::<TallyTurn>()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(TallyItem(turn))
            }
        }
        deserializer.deserialize_any(ItemVisitor)
    }
}
