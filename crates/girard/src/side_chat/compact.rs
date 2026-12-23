//! Rolling summary: a long side chat folds its oldest turns into a "so
//! far" note the model keeps seeing, instead of stopping.

use super::Turn;

/// Turns always kept verbatim.
pub const KEEP_RECENT: usize = 6;
/// The share of the model's window past which older turns are folded.
const FOLD_AT: f64 = 0.6;
/// The window assumed when the provider doesn't say.
pub const DEFAULT_WINDOW: u64 = 200_000;

/// Rough tokens in `text`: four characters a token.
pub fn tokens(text: &str) -> u64 {
    (text.chars().count() as u64).div_ceil(4)
}

/// Whether the prompt, with `turns`, is past the fold point of `window`.
pub fn should_fold(fixed: &str, turns: &[Turn], window: Option<u64>) -> bool {
    if turns.len() <= KEEP_RECENT {
        return false;
    }
    let window = window.unwrap_or(DEFAULT_WINDOW);
    let used = tokens(fixed) + turns.iter().map(|t| tokens(&t.text)).sum::<u64>();
    used as f64 > window as f64 * FOLD_AT
}

/// How many of the oldest turns to fold: all but the last
/// [`KEEP_RECENT`], ending on an answer so a question isn't split from it.
pub fn fold_count(turns: &[Turn]) -> usize {
    let mut n = turns.len().saturating_sub(KEEP_RECENT);
    while n > 0 && turns[n - 1].user {
        n -= 1;
    }
    n
}

/// What the summariser is asked.
pub fn summary_prompt(previous: Option<&str>, turns: &[Turn]) -> String {
    let mut out = String::from(
        "Summarise this side conversation so it can continue without the full text. \
         Keep facts, decisions, names, numbers and open questions; drop pleasantries. \
         Write at most 250 words, as plain prose.\n\n",
    );
    if let Some(previous) = previous {
        out.push_str(&format!("Summary so far:\n{previous}\n\n"));
    }
    out.push_str("Conversation:\n");
    for t in turns {
        let who = if t.user { "User" } else { "Assistant" };
        out.push_str(&format!("{who}: {}\n", t.text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turns(n: usize, len: usize) -> Vec<Turn> {
        (0..n)
            .map(|i| Turn {
                user: i % 2 == 0,
                text: "x".repeat(len),
            })
            .collect()
    }

    #[test]
    fn folds_only_past_the_threshold_with_turns_to_spare() {
        assert!(!should_fold("", &turns(KEEP_RECENT, 1_000_000), Some(1000)));
        assert!(!should_fold("", &turns(10, 100), Some(1000)));
        // 10 turns of 100 tokens each is past 60% of 1000.
        assert!(should_fold("", &turns(10, 400), Some(1000)));
        assert!(should_fold(&"y".repeat(4 * 700), &turns(8, 4), Some(1000)));
        assert!(!should_fold("", &turns(10, 400), None));
    }

    #[test]
    fn folds_whole_exchanges() {
        // 10 turns: user, answer, ... ; the oldest 4 fold.
        assert_eq!(fold_count(&turns(10, 1)), 4);
        // 11 turns: 5 would end on a question, so 4.
        assert_eq!(fold_count(&turns(11, 1)), 4);
        assert_eq!(fold_count(&turns(3, 1)), 0);
    }

    #[test]
    fn the_prompt_carries_the_previous_summary() {
        let p = summary_prompt(Some("Earlier: jitter."), &turns(2, 3));
        assert!(p.contains("Summary so far:\nEarlier: jitter."));
        assert!(p.contains("User: xxx\nAssistant: xxx\n"));
    }
}
