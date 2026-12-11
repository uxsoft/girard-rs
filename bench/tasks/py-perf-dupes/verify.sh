#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
timeout 10 python3 - <<'PYEOF'
import sys, random, time; sys.path.insert(0, ".")
from dupes import find_duplicates
assert find_duplicates([3, 1, 3, 2, 1, 3]) == [3, 1]
random.seed(1)
items = [random.randint(0, 300000) for _ in range(300000)]
t = time.time()
r = find_duplicates(items)
assert time.time() - t < 3, "too slow"
seen, want, rep = set(), [], set()
for x in items:
    if x in seen and x not in rep:
        want.append(x); rep.add(x)
    seen.add(x)
assert r == want
print("ok")
PYEOF
