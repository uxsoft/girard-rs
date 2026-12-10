#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
mkdir -p tests
cat > tests/hidden_roman.rs <<'RSEOF'
use roman::to_roman;
#[test]
fn romans() {
    for (n, r) in [(4, "IV"), (9, "IX"), (14, "XIV"), (40, "XL"), (90, "XC"), (400, "CD"), (944, "CMXLIV"), (1994, "MCMXCIV"), (3999, "MMMCMXCIX"), (8, "VIII")] {
        assert_eq!(to_roman(n), r, "{n}");
    }
}
RSEOF
cargo test --quiet --offline --test hidden_roman 2>&1 | tail -5
