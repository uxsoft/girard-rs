//! Side chats: short-lived conversations beside the agents, with no tools
//! and no files. `/btw` opens one that sees a session (a frozen digest of
//! its transcript); the command palette opens one with no project. They
//! live in memory only, and quitting Girard ends them all.

pub mod compact;
pub mod digest;
pub mod engine;

use std::time::Instant;

use agent_core::models::{ClaudeFamily, newest_of};
use futures::StreamExt as _;
use gpui_kit::*;

use crate::provider_hub::{SideChatChoice, SideChatVia, is_small_model};
use engine::{ClaudeChat, Delta};

/// What a side chat sees besides what the user types.
#[derive(Clone, Debug, PartialEq)]
pub enum Scope {
    /// Nothing: a chat with no project.
    Free,
    /// A session, as it stood when the chat opened.
    Session { session_id: String, title: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Turn {
    pub user: bool,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Idle,
    /// Folding older turns into the summary.
    Summarising,
    Streaming,
    Failed(String),
}

/// The longest title, from the first question, in characters.
const TITLE_CHARS: usize = 60;

pub struct SideChat {
    pub id: u64,
    pub scope: Scope,
    pub title: String,
    pub turns: Vec<Turn>,
    /// Older turns, folded.
    pub summary: Option<String>,
    /// How many turns the summary stands for.
    pub folded: usize,
    digest: Option<String>,
    pub model: Option<SideChatChoice>,
    pub status: Status,
    pub opened_at: Instant,
    /// The session it was about is gone (archived or deleted).
    pub session_gone: bool,
    /// How many turns the user has seen, for the minimised chip's "new
    /// answer" dot.
    pub seen_turns: usize,
    claude: Option<ClaudeChat>,
    /// Claude Code answers still to come for turns the user stopped: their
    /// text and their end are dropped, so they don't land on the next turn.
    stopped: usize,
    _turn: Option<Task<()>>,
    _pump: Option<Task<()>>,
}

impl SideChat {
    pub fn new(
        id: u64,
        scope: Scope,
        digest: Option<String>,
        model: Option<SideChatChoice>,
    ) -> Self {
        Self {
            id,
            scope,
            title: String::new(),
            turns: Vec::new(),
            summary: None,
            folded: 0,
            digest,
            model,
            status: Status::Idle,
            opened_at: Instant::now(),
            session_gone: false,
            seen_turns: 0,
            claude: None,
            stopped: 0,
            _turn: None,
            _pump: None,
        }
    }

    pub fn busy(&self) -> bool {
        matches!(self.status, Status::Streaming | Status::Summarising)
    }

    /// Every turn so far, the summarised ones included; it only grows.
    pub fn turns_so_far(&self) -> usize {
        self.folded + self.turns.len()
    }

    /// An answer arrived that the user hasn't seen.
    pub fn unseen(&self) -> bool {
        !self.busy()
            && self.turns_so_far() > self.seen_turns
            && self
                .turns
                .last()
                .is_some_and(|t| !t.user && !t.text.is_empty())
    }

    pub fn session_id(&self) -> Option<&str> {
        match &self.scope {
            Scope::Session { session_id, .. } => Some(session_id),
            Scope::Free => None,
        }
    }

    /// The title shown in lists: the first question, else a placeholder.
    pub fn label(&self) -> String {
        if self.title.is_empty() {
            "New chat".into()
        } else {
            self.title.clone()
        }
    }

    /// The last answer, if there is one.
    pub fn last_answer(&self) -> Option<&str> {
        self.turns
            .iter()
            .rev()
            .find(|t| !t.user && !t.text.trim().is_empty())
            .map(|t| t.text.as_str())
    }

    /// Asks `text`.
    pub fn send(&mut self, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_string();
        if text.is_empty() || self.busy() {
            return;
        }
        if self.title.is_empty() {
            self.title =
                crate::text::truncate(text.lines().next().unwrap_or_default(), TITLE_CHARS);
        }
        self.turns.push(Turn {
            user: true,
            text: text.clone(),
        });
        self.ask(text, cx);
    }

    /// Asks the last question again, after a failure.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.turns.last().is_some_and(|t| !t.user) {
            self.turns.pop();
        }
        let Some(text) = self.turns.last().filter(|t| t.user).map(|t| t.text.clone()) else {
            return;
        };
        // A Claude Code may hold the failed turn, or a half answer: start
        // a new one, which is given the turns again.
        self.restart_claude();
        self.ask(text, cx);
    }

    /// Stops the answer being written; what came so far stays.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if !self.busy() {
            return;
        }
        self._turn = None;
        if let Some(claude) = &self.claude
            && matches!(self.status, Status::Streaming)
        {
            claude.interrupt();
            self.stopped += 1;
        }
        self.drop_empty_answer();
        self.status = Status::Idle;
        cx.notify();
    }

    /// Answers from `model` from now on.
    pub fn set_model(&mut self, model: SideChatChoice, cx: &mut Context<Self>) {
        if self.model.as_ref() == Some(&model) {
            return;
        }
        self.cancel(cx);
        self.model = Some(model);
        // A Claude Code holds its conversation: the next one starts over
        // from the turns.
        self.restart_claude();
        cx.notify();
    }

    /// Ends the Claude Code, if any; the next question starts a new one.
    fn restart_claude(&mut self) {
        self.claude = None;
        self._pump = None;
        self.stopped = 0;
    }

    fn ask(&mut self, question: String, cx: &mut Context<Self>) {
        let Some(model) = self.model.clone() else {
            self.status = Status::Failed("Connect a provider in Settings to chat.".into());
            cx.notify();
            return;
        };
        match model.via {
            SideChatVia::Gateway { base_url, api_key } => {
                self.ask_gateway(base_url, api_key, model.choice, cx)
            }
            SideChatVia::ClaudeCode { env } => {
                self.ask_claude(&model.choice.model.id, &env, question, cx)
            }
        }
    }

    fn ask_gateway(
        &mut self,
        base_url: String,
        api_key: String,
        choice: crate::provider_hub::ModelChoice,
        cx: &mut Context<Self>,
    ) {
        let model = choice.model.id.clone();
        let window = choice.model.context_window;
        let fold = compact::should_fold(
            &engine::system_text(self.digest.as_deref(), self.summary.as_deref()),
            &self.turns,
            window,
        )
        .then(|| compact::fold_count(&self.turns))
        .filter(|&n| n > 0)
        .map(|n| {
            (
                compact::summary_prompt(self.summary.as_deref(), &self.turns[..n]),
                n,
            )
        });
        self.status = if fold.is_some() {
            Status::Summarising
        } else {
            Status::Streaming
        };
        cx.notify();
        self._turn = Some(cx.spawn(async move |this, cx| {
            if let Some((prompt, n)) = fold {
                let (b, k, m) = (base_url.clone(), api_key.clone(), model.clone());
                let summary = crate::runtime::on_tokio(async move {
                    engine::complete_gateway(&b, &k, &m, prompt).await
                })
                .await;
                let updated = this.update(cx, |c, cx| {
                    match summary {
                        Ok(summary) => {
                            c.summary = Some(summary);
                            c.turns.drain(..n);
                            c.folded += n;
                        }
                        // Go on without folding: the model may still fit it.
                        Err(e) => tracing::warn!("side chat: summarising failed: {e:#}"),
                    }
                    c.status = Status::Streaming;
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            let Ok(messages) = this.update(cx, |c, cx| {
                let system = engine::system_text(c.digest.as_deref(), c.summary.as_deref());
                let messages = engine::messages(&system, &c.turns);
                c.turns.push(Turn {
                    user: false,
                    text: String::new(),
                });
                cx.notify();
                messages
            }) else {
                return;
            };
            let (mut rx, _abort) = engine::stream_gateway(base_url, api_key, model, messages);
            while let Some(delta) = rx.next().await {
                if this.update(cx, |c, cx| c.apply(delta, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    fn ask_claude(
        &mut self,
        model: &str,
        env: &[(String, String)],
        question: String,
        cx: &mut Context<Self>,
    ) {
        let mut prompt = question;
        if self.claude.as_ref().is_none_or(ClaudeChat::ended) {
            let system = engine::system_text(self.digest.as_deref(), self.summary.as_deref());
            match ClaudeChat::start(model, &system, env) {
                Ok((claude, mut events)) => {
                    self.claude = Some(claude);
                    self.stopped = 0;
                    self._pump = Some(cx.spawn(async move |this, cx| {
                        while let Some(event) = events.next().await {
                            let Some(delta) = engine::claude_delta(event) else {
                                continue;
                            };
                            if this.update(cx, |c, cx| c.apply(delta, cx)).is_err() {
                                return;
                            }
                        }
                    }));
                }
                Err(e) => {
                    self.status = Status::Failed(format!("Couldn't start Claude Code: {e:#}"));
                    cx.notify();
                    return;
                }
            }
            // A new process hasn't seen the earlier turns (after a model
            // switch or a crash).
            let earlier = &self.turns[..self.turns.len().saturating_sub(1)];
            if !earlier.is_empty() {
                prompt = format!(
                    "{}\n\nNow the user asks:\n{prompt}",
                    compact::summary_prompt(None, earlier)
                        .split_once("Conversation:\n")
                        .map(|(_, c)| format!("Our conversation so far:\n{c}"))
                        .unwrap_or_default()
                );
            }
        }
        self.turns.push(Turn {
            user: false,
            text: String::new(),
        });
        self.status = Status::Streaming;
        if let Some(claude) = &self.claude {
            claude.send(&prompt);
        }
        cx.notify();
    }

    fn apply(&mut self, delta: Delta, cx: &mut Context<Self>) {
        let streaming = matches!(self.status, Status::Streaming);
        match delta {
            // Claude Code's process ended: between turns that is no failure.
            Delta::Ended(why) => {
                self.claude = None;
                self.stopped = 0;
                if !streaming {
                    return;
                }
                self.drop_empty_answer();
                self.status = Status::Failed(why);
            }
            // Still the tail of an answer the user stopped.
            Delta::Text(_) | Delta::Done | Delta::Failed(_) if self.stopped > 0 => {
                if !matches!(delta, Delta::Text(_)) {
                    self.stopped -= 1;
                }
                return;
            }
            _ if !streaming => return,
            Delta::Text(text) => match self.turns.last_mut() {
                Some(t) if !t.user => t.text.push_str(&text),
                _ => self.turns.push(Turn { user: false, text }),
            },
            Delta::Done => {
                self._turn = None;
                if self.last_turn_answered() {
                    self.status = Status::Idle;
                } else {
                    self.drop_empty_answer();
                    self.status = Status::Failed("The model returned no answer.".into());
                }
            }
            Delta::Failed(e) => {
                self._turn = None;
                self.drop_empty_answer();
                self.status = Status::Failed(e);
            }
        }
        cx.notify();
    }

    /// The last turn is an answer with something in it.
    fn last_turn_answered(&self) -> bool {
        self.turns
            .last()
            .is_some_and(|t| !t.user && !t.text.trim().is_empty())
    }

    fn drop_empty_answer(&mut self) {
        if self
            .turns
            .last()
            .is_some_and(|t| !t.user && t.text.trim().is_empty())
        {
            self.turns.pop();
        }
    }
}

/// The model a new side chat starts on: a Sonnet, the newest, from the
/// preferred provider first; else that provider's default model, avoiding
/// small ones; else the first listed.
pub fn default_choice(
    choices: &[SideChatChoice],
    prefer_provider: Option<&str>,
) -> Option<SideChatChoice> {
    let mut providers: Vec<&str> = Vec::new();
    if let Some(p) = prefer_provider
        && choices.iter().any(|c| c.choice.provider_id == p)
    {
        providers.push(p);
    }
    for c in choices {
        if !providers.contains(&c.choice.provider_id.as_str()) {
            providers.push(&c.choice.provider_id);
        }
    }
    let of = |p: &str| -> Vec<&SideChatChoice> {
        choices
            .iter()
            .filter(|c| c.choice.provider_id == p)
            .collect()
    };
    for p in &providers {
        let group = of(p);
        let models: Vec<_> = group.iter().map(|c| c.choice.model.clone()).collect();
        if let Some(m) = newest_of(&models, ClaudeFamily::Sonnet) {
            return group
                .into_iter()
                .find(|c| c.choice.model.id == m.id)
                .cloned();
        }
    }
    let group = of(providers.first()?);
    let big = |c: &&&SideChatChoice| !is_small_model(&c.choice.model.id);
    group
        .iter()
        .filter(big)
        .find(|c| c.choice.model.is_default)
        .or_else(|| group.iter().find(big))
        .or(group.first())
        .map(|c| (*c).clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider_hub::ModelChoice;
    use agent_core::ModelInfo;
    use gpui_kit::HeadlessAppContext;

    fn choice(provider: &str, id: &str, default: bool) -> SideChatChoice {
        let mut model = ModelInfo::new(id, id);
        model.is_default = default;
        SideChatChoice {
            choice: ModelChoice {
                provider_id: provider.into(),
                provider_name: provider.into(),
                model,
            },
            via: SideChatVia::Gateway {
                base_url: "b".into(),
                api_key: "k".into(),
            },
        }
    }

    fn pick(choices: &[SideChatChoice], prefer: Option<&str>) -> Option<String> {
        default_choice(choices, prefer)
            .map(|c| format!("{}/{}", c.choice.provider_id, c.choice.model.id))
    }

    #[::core::prelude::v1::test]
    fn prefers_the_newest_sonnet_of_the_preferred_provider() {
        let choices = vec![
            choice("copilot", "gpt-5", true),
            choice("copilot", "claude-sonnet-4.5", false),
            choice("anthropic", "claude-haiku-4-5", true),
            choice("anthropic", "claude-sonnet-4-5", false),
            choice("anthropic", "claude-sonnet-5-5", false),
        ];
        assert_eq!(
            pick(&choices, Some("anthropic")).unwrap(),
            "anthropic/claude-sonnet-5-5"
        );
        assert_eq!(
            pick(&choices, Some("copilot")).unwrap(),
            "copilot/claude-sonnet-4.5"
        );
        assert_eq!(pick(&choices, None).unwrap(), "copilot/claude-sonnet-4.5");
    }

    #[::core::prelude::v1::test]
    fn without_a_sonnet_avoids_small_models() {
        let choices = vec![
            choice("openai", "gpt-5-mini", true),
            choice("openai", "gpt-5", false),
        ];
        assert_eq!(pick(&choices, None).unwrap(), "openai/gpt-5");
        let only_small = vec![choice("openai", "gpt-5-mini", false)];
        assert_eq!(pick(&only_small, None).unwrap(), "openai/gpt-5-mini");
        assert_eq!(pick(&[], None), None);
    }

    fn turn(user: bool, text: &str) -> Turn {
        Turn {
            user,
            text: text.into(),
        }
    }

    /// A chat already writing an answer to one question.
    fn streaming(cx: &mut HeadlessAppContext) -> Entity<SideChat> {
        cx.update(|cx| {
            cx.new(|_| {
                let mut c = SideChat::new(1, Scope::Free, None, None);
                c.turns = vec![turn(true, "q"), turn(false, "")];
                c.status = Status::Streaming;
                c
            })
        })
    }

    fn apply(cx: &mut HeadlessAppContext, chat: &Entity<SideChat>, delta: Delta) {
        cx.update(|cx| chat.update(cx, |c, cx| c.apply(delta, cx)));
    }

    fn status(cx: &mut HeadlessAppContext, chat: &Entity<SideChat>) -> Status {
        cx.update(|cx| chat.read(cx).status.clone())
    }

    #[::core::prelude::v1::test]
    fn an_empty_answer_is_a_failure() {
        let mut cx = crate::workspace::test_support::plain_cx();
        let chat = streaming(&mut cx);
        apply(&mut cx, &chat, Delta::Done);
        assert_eq!(
            status(&mut cx, &chat),
            Status::Failed("The model returned no answer.".into())
        );
        assert_eq!(cx.update(|cx| chat.read(cx).turns.len()), 1);

        let chat = streaming(&mut cx);
        apply(&mut cx, &chat, Delta::Text("hi".into()));
        apply(&mut cx, &chat, Delta::Done);
        assert_eq!(status(&mut cx, &chat), Status::Idle);
    }

    #[::core::prelude::v1::test]
    fn ends_between_turns_are_no_failure() {
        let mut cx = crate::workspace::test_support::plain_cx();
        let chat = streaming(&mut cx);
        apply(&mut cx, &chat, Delta::Text("hi".into()));
        apply(&mut cx, &chat, Delta::Done);
        // Claude Code quitting while idle, or a late end: nothing changes.
        apply(&mut cx, &chat, Delta::Ended("Claude Code stopped.".into()));
        apply(&mut cx, &chat, Delta::Failed("late".into()));
        apply(&mut cx, &chat, Delta::Done);
        apply(&mut cx, &chat, Delta::Text("stray".into()));
        assert_eq!(status(&mut cx, &chat), Status::Idle);
        assert_eq!(
            cx.update(|cx| chat.read(cx).last_answer().unwrap().to_string()),
            "hi"
        );

        // Quitting mid-answer is.
        let chat = streaming(&mut cx);
        apply(&mut cx, &chat, Delta::Ended("Claude Code stopped.".into()));
        assert_eq!(
            status(&mut cx, &chat),
            Status::Failed("Claude Code stopped.".into())
        );
    }

    #[::core::prelude::v1::test]
    fn a_stopped_answers_tail_skips_the_next_turn() {
        let mut cx = crate::workspace::test_support::plain_cx();
        let chat = streaming(&mut cx);
        cx.update(|cx| {
            chat.update(cx, |c, cx| {
                // As if a Claude Code were answering when stopped.
                c.stopped = 1;
                c.status = Status::Idle;
                c.turns = vec![turn(true, "q"), turn(false, "half")];
                c.turns.push(turn(true, "next"));
                c.turns.push(turn(false, ""));
                c.status = Status::Streaming;
                cx.notify();
            })
        });
        // The stopped turn's end, then the next answer.
        apply(&mut cx, &chat, Delta::Text("rest of half".into()));
        apply(&mut cx, &chat, Delta::Failed("interrupted".into()));
        assert_eq!(status(&mut cx, &chat), Status::Streaming);
        apply(&mut cx, &chat, Delta::Text("answer".into()));
        apply(&mut cx, &chat, Delta::Done);
        assert_eq!(status(&mut cx, &chat), Status::Idle);
        assert_eq!(
            cx.update(|cx| chat.read(cx).last_answer().unwrap().to_string()),
            "answer"
        );
    }

    #[::core::prelude::v1::test]
    fn nothing_to_fold_goes_straight_to_answering() {
        let mut cx = crate::workspace::test_support::plain_cx();
        let mut model = choice("p", "m", true);
        model.choice.model.context_window = Some(100);
        let chat = cx.update(|cx| {
            cx.new(|_| {
                let mut c = SideChat::new(1, Scope::Free, None, Some(model));
                // Long, but only questions: no answer to end a fold on.
                c.turns = (0..compact::KEEP_RECENT + 2)
                    .map(|_| turn(true, &"x".repeat(1000)))
                    .collect();
                c
            })
        });
        cx.update(|cx| chat.update(cx, |c, cx| c.retry(cx)));
        assert_ne!(status(&mut cx, &chat), Status::Summarising);
    }

    #[::core::prelude::v1::test]
    fn a_sonnet_elsewhere_beats_the_preferred_providers_other_models() {
        let choices = vec![
            choice("ollama", "qwen3:8b", true),
            choice("anthropic", "claude-sonnet-5-5", false),
        ];
        assert_eq!(
            pick(&choices, Some("ollama")).unwrap(),
            "anthropic/claude-sonnet-5-5"
        );
    }
}
