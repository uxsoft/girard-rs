#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
mkdir -p tests
cat > tests/hidden_words.rs <<'RSEOF'
use wordfreq::top_words;
#[test]
fn words() {
    let t = "The cat and the hat. THE end; a cat's hat, and a bat!";
    let got = top_words(t, 4);
    let want: Vec<(String, usize)> = vec![("the".into(), 3), ("a".into(), 2), ("and".into(), 2), ("hat".into(), 2)];
    assert_eq!(got, want);
    assert!(top_words("", 3).is_empty());
    assert_eq!(top_words("x x y", 10).len(), 2);
}
RSEOF
cargo test --quiet --offline --test hidden_words 2>&1 | tail -5
