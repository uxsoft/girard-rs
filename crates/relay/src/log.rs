//! What the relay may write about who connects: never keys or payloads,
//! and ids only hashed.

use sha2::{Digest as _, Sha256};

/// 8 hex characters of `SHA-256("girard-relay-log/1" || id)`: enough to
/// follow one host or device through the log without naming it.
pub fn short_id(id: &str) -> String {
    let digest = Sha256::new()
        .chain_update(b"girard-relay-log/1")
        .chain_update(id.as_bytes())
        .finalize();
    digest[..4].iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_ids_are_stable_and_hide_the_id() {
        let id = "abcdefghijklmnopqrstuvwxyz";
        assert_eq!(short_id(id), short_id(id));
        assert_eq!(short_id(id).len(), 8);
        assert!(!id.contains(&short_id(id)));
        assert_ne!(short_id(id), short_id("bcdefghijklmnopqrstuvwxyza"));
    }
}
