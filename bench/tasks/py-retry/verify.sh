#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys; sys.path.insert(0, ".")
from retry import retry
waits = []
calls = {"n": 0}
@retry(3, exceptions=(KeyError,), base_delay=1, sleep=waits.append)
def flaky():
    calls["n"] += 1
    if calls["n"] < 3:
        raise KeyError("x")
    return "done"
assert flaky() == "done" and calls["n"] == 3 and waits == [1, 2], (calls, waits)
assert flaky.__name__ == "flaky"
calls["n"] = 0
@retry(2, exceptions=(KeyError,), sleep=lambda s: None)
def always():
    calls["n"] += 1
    raise KeyError("y")
try:
    always()
except KeyError:
    assert calls["n"] == 2
else:
    raise AssertionError
@retry(5, exceptions=(KeyError,), sleep=lambda s: None)
def other():
    calls["n"] += 1
    raise ValueError()
calls["n"] = 0
try:
    other()
except ValueError:
    assert calls["n"] == 1
print("ok")
PYEOF
