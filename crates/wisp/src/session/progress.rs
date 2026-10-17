//! The running turn's clock, output tokens and current activity, shown as
//! the transcript's last row while the agent works.

use std::time::{Duration, Instant};

use super::*;

/// Roughly how many characters a token covers, for estimates.
const CHARS_PER_TOKEN: usize = 4;

pub(super) struct TurnProgress {
    started: Instant,
    /// Output tokens of finished model responses.
    reported: u64,
    /// Characters streamed since the last report.
    pending_chars: usize,
}

impl TurnProgress {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            reported: 0,
            pending_chars: 0,
        }
    }

    fn estimate(&self) -> u64 {
        self.pending_chars.div_ceil(CHARS_PER_TOKEN) as u64
    }

    fn tokens(&self) -> u64 {
        self.reported + self.estimate()
    }
}

/// What the agent is doing right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Activity {
    WaitingForYou,
    Thinking,
    Writing,
    /// Running the named tool.
    Running(String),
    Working,
}

impl Activity {
    pub fn label(&self) -> String {
        match self {
            Self::WaitingForYou => "Waiting for you".into(),
            Self::Thinking => "Thinking".into(),
            Self::Writing => "Writing".into(),
            Self::Running(tool) => format!("Running {tool}"),
            Self::Working => "Working".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnIndicator {
    pub activity: Activity,
    pub elapsed: Duration,
    /// Output tokens so far, estimated until the provider reports them.
    pub tokens: u64,
}

impl Session {
    /// Marks the session busy, starting the turn clock unless it runs.
    pub(super) fn start_busy(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.progress.get_or_insert_with(TurnProgress::new);
        if self._clock.is_none() {
            // Redraw once a second so the elapsed time moves.
            self._clock = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let ticking = this
                        .update(cx, |s, cx| {
                            if s.busy {
                                cx.notify();
                            }
                            s.busy
                        })
                        .unwrap_or(false);
                    if !ticking {
                        break;
                    }
                }
            }));
        }
    }

    pub(super) fn end_busy(&mut self) {
        self.busy = false;
        self.progress = None;
        self._clock = None;
    }

    /// Counts streamed characters towards the token estimate.
    pub(super) fn count_streamed(&mut self, chars: usize) {
        if let Some(p) = &mut self.progress {
            p.pending_chars += chars;
        }
    }

    /// The provider's count replaces the estimate for what it covers; the
    /// larger of the two keeps the number from going down.
    pub(super) fn count_reported(&mut self, tokens: u64) {
        if let Some(p) = &mut self.progress {
            p.reported += tokens.max(p.estimate());
            p.pending_chars = 0;
        }
    }

    pub(super) fn indicator_visible(&self) -> bool {
        self.busy && self.progress.is_some() && !self.read_only()
    }

    /// The working row's contents, while the agent works.
    pub fn turn_indicator(&self) -> Option<TurnIndicator> {
        if !self.indicator_visible() {
            return None;
        }
        let progress = self.progress.as_ref()?;
        Some(TurnIndicator {
            activity: self.activity(),
            elapsed: progress.started.elapsed(),
            tokens: progress.tokens(),
        })
    }

    fn activity(&self) -> Activity {
        if self.has_pending() {
            return Activity::WaitingForYou;
        }
        let last = self.record.items.len().checked_sub(1);
        if last.is_some() && last == self.streaming_thinking {
            return Activity::Thinking;
        }
        if last.is_some() && last == self.streaming_text {
            return Activity::Writing;
        }
        self.record
            .items
            .iter()
            .rev()
            .take_while(|item| {
                !matches!(
                    item,
                    ChatItem::User { .. } | ChatItem::ImplementationRequest { .. }
                )
            })
            .find_map(|item| match item {
                ChatItem::Tool {
                    name, result: None, ..
                } => Some(Activity::Running(tool_label(name).to_string())),
                _ => None,
            })
            .unwrap_or(Activity::Working)
    }
}

/// A tool's name without its `mcp__<server>__` prefix.
fn tool_label(name: &str) -> &str {
    tool_parts(name).1
}

/// A tool's MCP server, if it has one, and its name without the
/// `mcp__<server>__` prefix.
pub(crate) fn tool_parts(name: &str) -> (Option<&str>, &str) {
    match name.strip_prefix("mcp__") {
        Some(rest) => match rest.split_once("__") {
            Some((server, tool)) => (Some(server), tool),
            None => (None, rest),
        },
        None => (None, name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn tool_labels_drop_mcp_prefixes() {
        assert_eq!(tool_label("Bash"), "Bash");
        assert_eq!(tool_label("mcp__figma__use_figma"), "use_figma");
        assert_eq!(tool_label("mcp__solo"), "solo");
        assert_eq!(
            tool_parts("mcp__github__get_me"),
            (Some("github"), "get_me")
        );
        assert_eq!(tool_parts("Read"), (None, "Read"));
    }
}
