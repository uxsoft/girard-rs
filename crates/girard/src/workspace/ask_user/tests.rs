//! Each kind of request is answered, times out, or ends when the harness
//! gives up on it.

use std::time::Duration;

use futures::{FutureExt as _, future::BoxFuture};
use gpui_kit::{Entity, HeadlessAppContext};
use serde_json::{Value, json};

use super::{Asked, Workspace};
use crate::{
    local_server::{GraphCall, decision_timeout},
    session::Session,
    store::{self, ChatItem, Decision},
    test_support::{HeadlessExt as _, plain_cx},
    workspace::peer_mcp::{PeerReply, PlannedChange},
};

struct Fixture {
    cx: HeadlessAppContext,
    workspace: Entity<Workspace>,
    session: Entity<Session>,
    _data: (tempfile::TempDir, store::TestDataDir),
}

fn open() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let data = store::TestDataDir::new(temp.path().join("data"));
    let project = store::ProjectRecord::new("Asks".into(), temp.path().into());
    store::save_projects(std::slice::from_ref(&project)).unwrap();
    let mut cx = plain_cx();
    let (_, workspace, session) = cx.open_workspace_with((900., 600.), |w, window, cx| {
        let record = store::SessionRecord::new(&project, store::AgentSetup::default());
        w.add_test_session(record, window, cx)
    });
    Fixture {
        cx,
        workspace,
        session,
        _data: (temp, data),
    }
}

/// The three kinds, each with its id prefix and the answer to a refusal.
fn kinds() -> Vec<(&'static str, Asked, Value)> {
    vec![
        (
            "mcp-",
            Asked::Mcp(PlannedChange::Delete { id: "docs".into() }),
            json!({"status": "denied"}),
        ),
        (
            "graph-",
            Asked::Graph(GraphCall {
                tool: "send_mail",
                args: json!({}),
            }),
            json!({
                "status": "declined",
                "note": "The user declined. Don't retry; ask what they'd like instead.",
            }),
        ),
        (
            "computer-",
            Asked::Computer {
                apps: vec!["Kate".into()],
            },
            json!({"status": "denied"}),
        ),
    ]
}

impl Fixture {
    /// Asks with `asked`; the answer, and the request's id.
    fn ask(
        &mut self,
        prefix: &str,
        asked: Asked,
    ) -> (BoxFuture<'static, Result<Value, String>>, String) {
        let (workspace, session) = (self.workspace.clone(), self.session.clone());
        let computer = matches!(asked, Asked::Computer { .. });
        let reply = self.cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                w.ask(
                    &session,
                    prefix,
                    asked,
                    false,
                    move |s, id, cx| {
                        if computer {
                            s.push_computer_access(id, json!({}), cx)
                        } else {
                            s.push_mcp_request(id, json!({}), cx)
                        }
                    },
                    cx,
                )
            })
        });
        let PeerReply::Later(answer) = reply else {
            panic!("a request answers later");
        };
        let ids = self.pending();
        assert_eq!(ids.len(), 1);
        assert!(ids[0].starts_with(prefix), "{}", ids[0]);
        (answer, ids[0].clone())
    }

    fn pending(&mut self) -> Vec<String> {
        let workspace = self.workspace.clone();
        self.cx
            .update(|cx| workspace.read(cx).pending_asks.keys().cloned().collect())
    }

    /// The decision on the card the request showed, read back if the idle
    /// session let its transcript go once nothing waited in it.
    fn card(&mut self, request_id: &str) -> Decision {
        let session = self.session.clone();
        self.cx.update(|cx| {
            session.update(cx, |s, cx| s.ensure_transcript(cx));
            session
                .read(cx)
                .record
                .items
                .iter()
                .find_map(|i| match i {
                    ChatItem::McpRequest {
                        request_id: id,
                        decision,
                        ..
                    }
                    | ChatItem::ComputerAccess {
                        request_id: id,
                        decision,
                        ..
                    } if id == request_id => Some(*decision),
                    _ => None,
                })
                .unwrap()
        })
    }
}

#[::core::prelude::v1::test]
fn a_refused_request_answers_the_agent() {
    let mut f = open();
    for (prefix, asked, refused) in kinds() {
        let (answer, id) = f.ask(prefix, asked);
        let workspace = f.workspace.clone();
        f.cx.update(|cx| {
            workspace.update(cx, |w, cx| match prefix {
                "mcp-" | "graph-" => w.mcp_decided(&id, false, Vec::new(), cx),
                _ => w.computer_decided(&id, false, cx),
            })
        });
        f.cx.run_until_parked();
        assert_eq!(answer.now_or_never(), Some(Ok(refused)), "{prefix}");
        assert!(f.pending().is_empty());
    }
}

#[::core::prelude::v1::test]
fn an_unanswered_request_times_out() {
    let mut f = open();
    for (prefix, asked, _) in kinds() {
        let (answer, id) = f.ask(prefix, asked);
        f.cx.advance_clock(decision_timeout(false) + Duration::from_secs(1));
        f.cx.run_until_parked();
        assert_eq!(
            answer.now_or_never(),
            Some(Ok(json!({
                "status": "cancelled",
                "reason": "The user didn't answer in time.",
            }))),
            "{prefix}"
        );
        assert!(f.pending().is_empty());
        assert_ne!(f.card(&id), Decision::Pending, "{prefix}");
    }
}

#[::core::prelude::v1::test]
fn a_request_the_harness_gives_up_on_ends() {
    let mut f = open();
    for (prefix, asked, _) in kinds() {
        let (answer, id) = f.ask(prefix, asked);
        assert_eq!(f.card(&id), Decision::Pending);
        drop(answer);
        f.cx.run_until_parked();
        assert!(f.pending().is_empty(), "{prefix}");
        assert_ne!(f.card(&id), Decision::Pending, "{prefix}");
    }
}

#[::core::prelude::v1::test]
fn an_answer_of_the_wrong_kind_leaves_the_request_waiting() {
    let mut f = open();
    for (prefix, asked, refused) in kinds() {
        let (mut answer, id) = f.ask(prefix, asked);
        let workspace = f.workspace.clone();
        f.cx.update(|cx| {
            workspace.update(cx, |w, cx| {
                if prefix != "computer-" {
                    w.computer_decided(&id, false, cx);
                }
                if prefix != "graph-" {
                    w.graph_decided(&id, false, cx);
                }
                if prefix == "computer-" {
                    w.mcp_decided(&id, false, Vec::new(), cx);
                }
            })
        });
        f.cx.run_until_parked();
        assert_eq!((&mut answer).now_or_never(), None, "{prefix}");
        assert_eq!(f.pending(), std::slice::from_ref(&id), "{prefix}");
        assert_eq!(f.card(&id), Decision::Pending, "{prefix}");
        f.cx.update(|cx| {
            workspace.update(cx, |w, cx| match prefix {
                "mcp-" | "graph-" => w.mcp_decided(&id, false, Vec::new(), cx),
                _ => w.computer_decided(&id, false, cx),
            })
        });
        f.cx.run_until_parked();
        assert_eq!(answer.now_or_never(), Some(Ok(refused)), "{prefix}");
    }
}
