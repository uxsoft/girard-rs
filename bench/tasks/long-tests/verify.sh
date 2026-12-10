#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys; sys.path.insert(0, ".")
from stats import median, mean
assert median([4, 1, 3, 2]) == 2.5
assert median([5, 1, 3]) == 3
assert median([7]) == 7
assert mean([1, 2, 3]) == 2
print("ok")
PYEOF
