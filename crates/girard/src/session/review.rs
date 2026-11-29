//! The checklist of code review findings a ticket session shows, which the
//! user edits before the chosen findings go to the ticket's agent.
use super::*;
use crate::{kanban::review, store::ReviewItem};
use agent_core::HarnessKind;

impl Session {
    /// Adds a reviewer's findings for the user to choose from. With none,
    /// there is nothing to decide.
    pub fn add_review_findings(
        &mut self,
        reviewer: String,
        findings: Vec<ReviewItem>,
        cx: &mut Context<Self>,
    ) {
        self.ensure_transcript(cx);
        let decision = if findings.is_empty() {
            Decision::Denied
        } else {
            Decision::Pending
        };
        self.record.items.push(ChatItem::ReviewFindings {
            reviewer,
            findings,
            decision,
        });
        self.record.updated_at = Utc::now();
        self.save();
        self.changed(cx);
    }

    /// Edits the findings of pending checklist `ix`; false once decided.
    pub fn edit_review(
        &mut self,
        ix: usize,
        edit: impl FnOnce(&mut Vec<ReviewItem>),
        cx: &mut Context<Self>,
    ) -> bool {
        self.ensure_transcript(cx);
        let Some(ChatItem::ReviewFindings {
            findings,
            decision: Decision::Pending,
            ..
        }) = self.record.items.get_mut(ix)
        else {
            return false;
        };
        edit(findings);
        self.touch(ix);
        self.save();
        self.changed(cx);
        true
    }

    /// Asks the workspace to send the checked findings of checklist `ix`,
    /// or to dismiss them.
    pub fn decide_review(&mut self, ix: usize, send: bool, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if matches!(
            self.record.items.get(ix),
            Some(ChatItem::ReviewFindings {
                decision: Decision::Pending,
                ..
            })
        ) {
            cx.emit(SessionEvent::ReviewDecided { item: ix, send });
        }
    }

    /// Records that checklist `ix` was sent (`Allowed`) or dismissed (`Denied`).
    pub fn settle_review(&mut self, ix: usize, decision: Decision, cx: &mut Context<Self>) {
        self.ensure_transcript(cx);
        if let Some(ChatItem::ReviewFindings { decision: d, .. }) = self.record.items.get_mut(ix) {
            *d = decision;
            self.touch(ix);
            self.save();
            self.changed(cx);
        }
    }

    /// The checklist still waiting for the user, if any.
    pub fn pending_review(&self) -> Option<usize> {
        if !self.transcript_loaded() {
            return None;
        }
        self.record.items.iter().rposition(|item| {
            matches!(
                item,
                ChatItem::ReviewFindings {
                    decision: Decision::Pending,
                    ..
                }
            )
        })
    }

    /// The checked findings of checklist `ix`, and who reviewed.
    pub fn checked_findings(&self, ix: usize) -> Option<(String, Vec<String>)> {
        if !self.transcript_loaded() {
            return None;
        }
        match self.record.items.get(ix) {
            Some(ChatItem::ReviewFindings {
                reviewer, findings, ..
            }) => Some((
                reviewer.clone(),
                findings
                    .iter()
                    .filter(|f| f.checked && !f.text.trim().is_empty())
                    .map(|f| f.text.clone())
                    .collect(),
            )),
            _ => None,
        }
    }

    /// The findings of the `ReportFindings` call at item `ix`, or of the
    /// session's latest one, with its item.
    pub fn reported_findings(&self, ix: Option<usize>) -> Option<(usize, Vec<review::Finding>)> {
        if !self.transcript_loaded() {
            return None;
        }
        let input = |ix: usize| match self.record.items.get(ix) {
            Some(ChatItem::Tool { name, input, .. }) if name == review::REPORT_FINDINGS_TOOL => {
                Some(input)
            }
            _ => None,
        };
        let ix = match ix {
            Some(ix) => ix,
            None => (0..self.record.items.len())
                .rev()
                .find(|&ix| input(ix).is_some())?,
        };
        Some((ix, review::from_report_findings(input(ix)?)?))
    }

    /// The session's last reply, which only the live harness suite reads.
    #[cfg(all(test, target_os = "linux"))]
    pub fn last_reply(&self) -> Option<&str> {
        self.record.items.iter().rev().find_map(|item| match item {
            ChatItem::Assistant { text, .. } => Some(text.as_str()),
            _ => None,
        })
    }

    /// The findings of the reviewer's review: Claude Code reports them with
    /// a tool call; Codex and Copilot write them in their last reply. Only
    /// the turn since the last review request counts, so a retry never
    /// returns an earlier attempt's findings.
    pub fn review_findings(&self) -> Option<Vec<review::Finding>> {
        if !self.transcript_loaded() {
            return None;
        }
        let mut items = self
            .record
            .items
            .iter()
            .rev()
            .take_while(|item| !matches!(item, ChatItem::User { .. }));
        match self.record.setup.harness {
            HarnessKind::ClaudeCode => items
                .find_map(|item| match item {
                    ChatItem::Tool { name, input, .. } if name == review::REPORT_FINDINGS_TOOL => {
                        Some(input)
                    }
                    _ => None,
                })
                .and_then(review::from_report_findings),
            harness => {
                let reply = items.find_map(|item| match item {
                    ChatItem::Assistant { text, .. } => Some(text.as_str()),
                    _ => None,
                })?;
                match harness {
                    HarnessKind::Codex => review::parse_codex(reply, &self.record.cwd),
                    _ => review::parse_copilot(reply),
                }
            }
        }
    }
}
