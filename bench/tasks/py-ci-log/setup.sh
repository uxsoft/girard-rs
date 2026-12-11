#!/usr/bin/env bash
set -e
mkdir -p logs
python3 - <<'PYEOF'
import random
random.seed(3)
lines = []
for i in range(30000):
    lines.append(f"2026-12-01T10:{i//600%60:02d}:{i%60:02d}Z INFO step {i}: compiling module m{random.randint(1,999)} ok")
lines.insert(28731, "tests/test_periods.py::test_month_end FAILED")
lines.insert(28732, "E   ValueError: month must be in 1..12")
lines.insert(28733, "billing/periods.py:6: in month_end -> nxt = date(d.year, d.month + 1, 1)")
open("logs/ci.log", "w").write("\n".join(lines) + "\n")
PYEOF
