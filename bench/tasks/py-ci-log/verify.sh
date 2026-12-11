#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys; sys.path.insert(0, ".")
from datetime import date
from billing.periods import month_end
assert month_end(date(2026, 12, 3)) == date(2026, 12, 31)
assert month_end(date(2024, 2, 1)) == date(2024, 2, 29)
assert month_end(date(2026, 1, 31)) == date(2026, 1, 31)
print("ok")
PYEOF
