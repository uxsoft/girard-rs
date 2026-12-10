#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
mkdir -p tests
cat > tests/hidden_ring.rs <<'RSEOF'
use ring::RingBuffer;
#[test]
fn fifo() {
    let mut r = RingBuffer::new(3);
    for i in 0..5 { r.push(i); }
    assert_eq!(r.len(), 3);
    assert_eq!((r.pop(), r.pop()), (Some(2), Some(3)));
    r.push(5); r.push(6);
    assert_eq!((r.pop(), r.pop(), r.pop(), r.pop()), (Some(4), Some(5), Some(6), None));
    for i in 0..10 { r.push(i); if i % 2 == 0 { r.pop(); } }
    let mut rest = Vec::new();
    while let Some(x) = r.pop() { rest.push(x); }
    assert_eq!(rest, vec![7, 8, 9]);
}
RSEOF
cargo test --quiet --offline --test hidden_ring 2>&1 | tail -5
