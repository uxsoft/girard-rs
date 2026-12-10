#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys; sys.path.insert(0, ".")
from pager import paginate
items = list(range(10))
assert paginate(items, 1, 3) == ([0, 1, 2], 4), paginate(items, 1, 3)
assert paginate(items, 4, 3) == ([9], 4)
assert paginate(items, 2, 5) == ([5, 6, 7, 8, 9], 2)
assert paginate([], 1, 5) == ([], 0)
print("ok")
PYEOF
