#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys; sys.path.insert(0, ".")
from config import load_config as l
assert l("{}") == {"retries": 3, "timeout_s": 30, "log": {"level": "info"}}, l("{}")
assert l('{"retries": 5, "log": {"level": "debug"}}') == {"retries": 5, "timeout_s": 30, "log": {"level": "debug"}}
for bad in ['{"retry": 1}', '{"log": {"lvl": "x"}}']:
    try:
        l(bad)
    except ValueError as e:
        assert ("retry" in str(e)) or ("lvl" in str(e)), e
    else:
        raise AssertionError(bad)
print("ok")
PYEOF
