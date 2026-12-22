//! What the host and the controller share about their relay socket: the
//! wait before reconnecting, and a socket error put for people.

use std::time::Duration;

/// The wait before reconnect attempt `attempt` (from 0): doubling from a
/// second up to a minute, give or take a quarter.
pub fn backoff(attempt: u32, jitter: f64) -> Duration {
    let base = (1u64 << attempt.min(6)).min(60) as f64;
    Duration::from_secs_f64(base * (0.75 + 0.5 * jitter.clamp(0.0, 1.0)))
}

/// A random number from 0 to 1, to spread reconnects out.
pub fn jitter() -> f64 {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b) as f64 / u32::MAX as f64
}

/// A socket error as the user reads it.
pub fn friendly(error: &str) -> String {
    if error.contains("dns") || error.contains("failed to lookup") {
        "Couldn't find the relay.".into()
    } else if error.contains("Connection refused") {
        "The relay isn't running.".into()
    } else {
        let mut text = error.to_string();
        if let Some(first) = text.get(..1) {
            text = first.to_uppercase() + &text[1..];
        }
        if !text.ends_with('.') {
            text.push('.');
        }
        text
    }
}
