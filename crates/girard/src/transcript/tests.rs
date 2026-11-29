use super::*;
use serde_json::{Value, json};

/// The checks as they scanned the items before the digest, kept to prove
/// the digest answers the same.
mod legacy {
    use crate::store::{ChatItem, Decision};

    pub fn has_pending(items: &[ChatItem]) -> bool {
        items.iter().rev().any(|it| {
            matches!(
                it,
                ChatItem::Permission {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Plan {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Question {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::McpRequest {
                    decision: Decision::Pending,
                    ..
                }
            )
        })
    }

    pub fn has_pending_action(items: &[ChatItem]) -> bool {
        items.iter().rev().any(|item| {
            matches!(
                item,
                ChatItem::Question {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Permission {
                    decision: Decision::Pending,
                    ..
                }
            )
        })
    }

    /// The parts of `plan_ready` that read the items.
    pub fn plan_items_ready(items: &[ChatItem], busy: bool) -> bool {
        !items.iter().any(|i| {
            matches!(
                i,
                ChatItem::Question {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::Permission {
                    decision: Decision::Pending,
                    ..
                } | ChatItem::McpRequest {
                    decision: Decision::Pending,
                    ..
                }
            )
        }) && !items
            .iter()
            .rev()
            .take_while(|i| {
                !matches!(
                    i,
                    ChatItem::User { .. } | ChatItem::ImplementationRequest { .. }
                )
            })
            .any(|i| {
                matches!(
                    i,
                    ChatItem::Question {
                        decision: Decision::Pending | Decision::Cancelled,
                        ..
                    } | ChatItem::Permission {
                        decision: Decision::Pending,
                        ..
                    }
                )
            })
            && (!busy
                || items.iter().any(|i| {
                    matches!(
                        i,
                        ChatItem::Plan {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                }))
    }

    pub fn merge_reply(items: &[ChatItem]) -> bool {
        matches!(items.iter().rev().find(|item| matches!(item,
            ChatItem::Assistant { .. } | ChatItem::User { .. } | ChatItem::ImplementationRequest { .. })),
            Some(ChatItem::Assistant { text, .. }) if text.trim_end().ends_with("<girard_merge_ready/>"))
    }

    pub fn has_user(items: &[ChatItem]) -> bool {
        items.iter().any(|i| matches!(i, ChatItem::User { .. }))
    }

    pub fn last_request(items: &[ChatItem]) -> Option<&str> {
        items.iter().rev().find_map(|i| match i {
            ChatItem::User { text, .. } | ChatItem::ImplementationRequest { text } => {
                Some(text.as_str())
            }
            _ => None,
        })
    }
}

fn plan_ready_from(flags: DigestFlags, busy: bool) -> bool {
    !(flags.pending_question || flags.pending_permission || flags.pending_mcp)
        && !flags.last_turn_question_open
        && !flags.last_turn_permission_pending
        && (!busy || flags.pending_plan)
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn decision(&mut self) -> Decision {
        [
            Decision::Pending,
            Decision::Allowed,
            Decision::AllowedAlways,
            Decision::Denied,
            Decision::Cancelled,
        ][self.below(5) as usize]
    }
}

fn item(rng: &mut Rng, ix: usize) -> ChatItem {
    let text = format!("message {ix}");
    match rng.below(11) {
        0 => ChatItem::User {
            text,
            presentation: None,
            attachments: Vec::new(),
        },
        1 => ChatItem::ImplementationRequest { text },
        2 => ChatItem::Assistant {
            text: if rng.below(3) == 0 {
                format!("{text}\n<girard_merge_ready/>  ")
            } else {
                text
            },
            presentation: None,
        },
        3 => ChatItem::Question {
            request_id: ix.to_string(),
            input: Value::Null,
            answers: Vec::new(),
            decision: rng.decision(),
        },
        4 => ChatItem::Permission {
            request_id: ix.to_string(),
            tool_name: "Bash".into(),
            input: Value::Null,
            reason: None,
            suggestions: Value::Null,
            mcp_server: None,
            decision: rng.decision(),
        },
        5 => ChatItem::Plan {
            request_id: ix.to_string(),
            input: json!({"plan": text}),
            decision: rng.decision(),
        },
        6 => ChatItem::McpRequest {
            request_id: ix.to_string(),
            request: Value::Null,
            decision: rng.decision(),
        },
        7 => ChatItem::Result {
            is_error: false,
            duration_ms: 10,
            num_turns: 1,
            input_tokens: 5,
            output_tokens: 6,
            cached_tokens: 0,
            at: None,
            model: None,
            harness: None,
            timing: None,
        },
        8 => ChatItem::Tool {
            id: format!("t{ix}"),
            name: "TodoWrite".into(),
            input: json!({"todos": [{"content": text, "status": "pending", "activeForm": "x"}]}),
            result: Some("ok".into()),
            images: Vec::new(),
            is_error: false,
            nested: false,
        },
        9 => ChatItem::Thinking { text },
        _ => ChatItem::Notice {
            kind: crate::store::NoticeKind::Info,
            text,
            action: None,
        },
    }
}

#[test]
fn digest_answers_as_the_scans_did() {
    for seed in 1..40u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let items: Vec<ChatItem> = (0..60).map(|ix| item(&mut rng, ix)).collect();
        for end in 0..=items.len() {
            let prefix = &items[..end];
            let transcript = Transcript::from(prefix.to_vec());
            let flags = transcript.flags();
            let context = format!("seed {seed}, {end} items");
            assert_eq!(flags.pending(), legacy::has_pending(prefix), "{context}");
            assert_eq!(
                flags.pending_question || flags.pending_permission,
                legacy::has_pending_action(prefix),
                "{context}"
            );
            for busy in [false, true] {
                assert_eq!(
                    plan_ready_from(flags, busy),
                    legacy::plan_items_ready(prefix, busy),
                    "{context}, busy {busy}"
                );
            }
            assert_eq!(
                flags.merge_ready_reply,
                legacy::merge_reply(prefix),
                "{context}"
            );
            assert_eq!(flags.has_user, legacy::has_user(prefix), "{context}");
            assert_eq!(
                transcript.last_request(),
                legacy::last_request(prefix),
                "{context}"
            );
            assert_eq!(transcript.todos(), crate::todos::todos(prefix), "{context}");

            // An unloaded transcript answers from its digest.
            let digest = TranscriptDigest::of(&transcript, None);
            let unloaded = Transcript::unloaded(digest);
            assert_eq!(unloaded.flags(), flags, "{context}");
            assert_eq!(unloaded.item_count(), end);
            assert_eq!(unloaded.todos(), transcript.todos());
            assert_eq!(unloaded.last_request(), transcript.last_request());
            assert_eq!(
                unloaded.results().count(),
                transcript.results().count(),
                "{context}"
            );
        }
    }
}

#[test]
fn changes_refresh_the_cached_flags() {
    let mut transcript = Transcript::from(vec![ChatItem::Plan {
        request_id: "1".into(),
        input: Value::Null,
        decision: Decision::Pending,
    }]);
    assert!(transcript.flags().pending_plan);
    let rev = transcript.rev();
    // A pending save shares the item; the change copies it.
    let saved = transcript.clone();
    if let Some(ChatItem::Plan { decision, .. }) = transcript.get_mut(0) {
        *decision = Decision::Allowed;
    }
    assert!(!transcript.flags().pending_plan);
    assert!(saved.flags().pending_plan, "the saved copy is unchanged");
    assert!(transcript.rev() > rev);
    transcript.push(ChatItem::User {
        text: "hi".into(),
        presentation: None,
        attachments: Vec::new(),
    });
    assert!(transcript.flags().has_user);
    assert_eq!(transcript.cancel_pending(), None);
}

#[test]
fn restarts_cancel_pending_requests() {
    let mut transcript = Transcript::from(vec![
        ChatItem::Notice {
            kind: crate::store::NoticeKind::Info,
            text: "x".into(),
            action: None,
        },
        ChatItem::Question {
            request_id: "1".into(),
            input: Value::Null,
            answers: Vec::new(),
            decision: Decision::Pending,
        },
    ]);
    let digest = TranscriptDigest::of(&transcript, None).after_restart();
    assert_eq!(transcript.cancel_pending(), Some(1));
    // The digest of a restarted session matches the reloaded transcript.
    assert_eq!(digest.flags, transcript.flags());
}

#[test]
fn cancelling_leaves_an_idle_unloaded_transcript_alone() {
    // Stopping a session whose transcript is on disk only, as moving a
    // ticket to Done does to its reviewer, crashed reading the items.
    let transcript = Transcript::from(vec![ChatItem::Question {
        request_id: "1".into(),
        input: Value::Null,
        answers: Vec::new(),
        decision: Decision::Pending,
    }]);
    let digest = TranscriptDigest::of(&transcript, None).after_restart();
    let mut unloaded = Transcript::unloaded_from(digest, std::path::Path::new("/nonexistent"));
    assert_eq!(unloaded.cancel_pending(), None);
    assert!(
        !unloaded.is_loaded(),
        "nothing waited, so nothing was read back"
    );
}

#[test]
fn cancelling_reads_back_an_unloaded_transcript_that_waits() {
    let items = vec![ChatItem::Question {
        request_id: "1".into(),
        input: Value::Null,
        answers: Vec::new(),
        decision: Decision::Pending,
    }];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.json");
    std::fs::write(&path, serde_json::json!({ "items": items }).to_string()).unwrap();
    let digest = TranscriptDigest::of(&Transcript::from(items), None);
    assert!(digest.flags.pending());
    let mut unloaded = Transcript::unloaded_from(digest, &path);
    unloaded.cancel_pending();
    assert!(unloaded.is_loaded());
    assert!(matches!(
        unloaded.get(0),
        Some(ChatItem::Question {
            decision: Decision::Cancelled,
            ..
        })
    ));
}

#[test]
fn transcripts_keep_the_saved_format() {
    let items = vec![
        ChatItem::User {
            text: "hi".into(),
            presentation: None,
            attachments: Vec::new(),
        },
        ChatItem::Thinking { text: "hm".into() },
    ];
    let transcript = Transcript::from(items.clone());
    assert_eq!(
        serde_json::to_value(&transcript).unwrap(),
        serde_json::to_value(&items).unwrap()
    );
    let back: Transcript = serde_json::from_value(serde_json::to_value(&items).unwrap()).unwrap();
    assert_eq!(back.len(), 2);
    let unloaded = Transcript::unloaded(TranscriptDigest::of(&transcript, None));
    assert!(
        serde_json::to_vec(&unloaded).is_err(),
        "writing an unloaded transcript would wipe it"
    );
}
