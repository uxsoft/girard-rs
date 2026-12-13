//! The card the keys answer while the message box is empty, and what's picked
//! on question cards.

use super::*;
use crate::question_card::Question;
use std::time::Duration;

/// Keys are ignored for this long once a card shows its keys, so one meant
/// for something else doesn't answer it.
const KEY_GUARD: Duration = Duration::from_millis(500);

/// A key that answers a card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardKey {
    Enter,
    ShiftEnter,
    Escape,
    /// 1 to 9.
    Digit(usize),
}

/// What's picked on a question card so far. The session keeps it: the card
/// itself is dropped while it's scrolled away, and the keys pick too.
#[derive(Clone, Debug, Default)]
pub struct QuestionPicks {
    /// The question shown.
    pub step: usize,
    /// The options picked for each question.
    pub picked: Vec<Vec<usize>>,
    /// The free-text answer for each question.
    pub other: Vec<String>,
}

impl Session {
    /// The message box was emptied or filled: the keys answer cards only
    /// while it's empty.
    pub fn set_answers_keys(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.answers_keys != on {
            self.answers_keys = on;
            // The box may have been emptied with the key that would answer.
            if let Some((_, since)) = &mut self.key_card {
                *since = crate::motion::now(cx);
            }
            cx.notify();
        }
    }

    /// Whether row `ix` is the card the keys answer, so it names them.
    pub fn shows_keys(&self, ix: usize) -> bool {
        self.answers_keys && self.key_card.is_some_and(|(card, _)| card == ix)
    }

    /// Finds the card the keys answer: the first one waiting.
    pub(super) fn find_key_card(&mut self, cx: &App) {
        let flags = self.record.items.flags();
        let waits = flags.pending_permission || flags.pending_question || flags.pending_plan;
        let card = (waits && self.transcript_loaded() && !self.read_only())
            .then(|| {
                self.record.items.iter().position(|item| {
                    matches!(
                        item,
                        ChatItem::Permission {
                            decision: Decision::Pending,
                            ..
                        } | ChatItem::Question {
                            decision: Decision::Pending,
                            ..
                        } | ChatItem::Plan {
                            decision: Decision::Pending,
                            ..
                        }
                    )
                })
            })
            .flatten();
        if card != self.key_card.map(|(ix, _)| ix) {
            self.key_card = card.map(|ix| (ix, crate::motion::now(cx)));
        }
    }

    /// Answers the waiting card with `key`. Whether the key was the card's.
    pub fn answer_key(
        &mut self,
        key: CardKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((ix, since)) = self.key_card.filter(|_| self.answers_keys) else {
            return false;
        };
        if crate::motion::now(cx).saturating_duration_since(since) < KEY_GUARD {
            // A digit is more likely the start of a message.
            return !matches!(key, CardKey::Digit(_));
        }
        if self.refusal_input(ix).is_some() {
            match key {
                CardKey::Enter => self.refuse(cx),
                CardKey::Escape => self.escape_refusal(cx),
                _ => return false,
            }
            return true;
        }
        match (self.record.items.get(ix), key) {
            (Some(ChatItem::Permission { .. }), CardKey::Enter) => {
                self.respond_permission(ix, PermissionChoice::Allow, cx)
            }
            (Some(ChatItem::Permission { .. }), CardKey::ShiftEnter) => {
                self.respond_permission(ix, PermissionChoice::AllowAlways, cx)
            }
            (Some(ChatItem::Permission { .. } | ChatItem::Plan { .. }), CardKey::Escape) => {
                self.start_refusal(ix, window, cx)
            }
            (Some(ChatItem::Question { .. }), CardKey::Enter) => self.advance_question(ix, cx),
            (Some(ChatItem::Question { .. }), CardKey::Digit(n)) => {
                let q = self.question_picks(ix).step;
                let options = self.questions(ix).get(q).map_or(0, |q| q.options.len());
                if n > options {
                    return false;
                }
                self.pick_answer(ix, q, n - 1, cx);
            }
            _ => return false,
        }
        true
    }

    // MARK: Questions

    fn questions(&self, ix: usize) -> Vec<Question> {
        match self.record.items.get(ix) {
            Some(ChatItem::Question { input, .. }) => Question::all(input),
            _ => Vec::new(),
        }
    }

    /// What's picked on question card `ix`.
    pub fn question_picks(&self, ix: usize) -> QuestionPicks {
        self.question_picks.get(&ix).cloned().unwrap_or_else(|| {
            let questions = self.questions(ix).len();
            QuestionPicks {
                step: 0,
                picked: vec![Vec::new(); questions],
                other: vec![String::new(); questions],
            }
        })
    }

    fn change_picks(
        &mut self,
        ix: usize,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut QuestionPicks),
    ) {
        let mut picks = self.question_picks(ix);
        change(&mut picks);
        self.question_picks.insert(ix, picks);
        self.touch(ix);
        self.changed(cx);
    }

    /// Picks option `o` of question `q`, or unpicks it where several may be.
    pub fn pick_answer(&mut self, ix: usize, q: usize, o: usize, cx: &mut Context<Self>) {
        let Some(multi) = self.questions(ix).get(q).map(|q| q.multi) else {
            return;
        };
        self.change_picks(ix, cx, |picks| {
            let picked = &mut picks.picked[q];
            if !multi {
                *picked = vec![o];
                picks.other[q].clear();
            } else if let Some(at) = picked.iter().position(|&p| p == o) {
                picked.remove(at);
            } else {
                picked.push(o);
            }
        });
    }

    /// The answer typed to question `q`, which replaces a single choice.
    pub fn type_answer(&mut self, ix: usize, q: usize, text: String, cx: &mut Context<Self>) {
        let Some(multi) = self.questions(ix).get(q).map(|q| q.multi) else {
            return;
        };
        if self.question_picks(ix).other[q] == text {
            return;
        }
        self.change_picks(ix, cx, |picks| {
            if !multi && !text.is_empty() {
                picks.picked[q].clear();
            }
            picks.other[q] = text;
        });
    }

    pub fn question_back(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.change_picks(ix, cx, |picks| picks.step = picks.step.saturating_sub(1));
    }

    /// The next question, or Submit on the last one. Nothing until the one
    /// shown is answered.
    pub fn advance_question(&mut self, ix: usize, cx: &mut Context<Self>) {
        let questions = self.questions(ix);
        let picks = self.question_picks(ix);
        if questions
            .get(picks.step)
            .and_then(|q| q.answer(&picks, picks.step))
            .is_none()
        {
            return;
        }
        if picks.step + 1 < questions.len() {
            return self.change_picks(ix, cx, |picks| picks.step += 1);
        }
        let answers: Option<Vec<String>> = questions
            .iter()
            .enumerate()
            .map(|(q, question)| question.answer(&picks, q))
            .collect();
        if let Some(answers) = answers {
            self.submit_answers(ix, answers, cx);
        }
    }
}
