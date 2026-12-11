#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import json
got = json.load(open("config.json"))
want = {"server": {"host": "0.0.0.0", "port": 8080, "debug": False}, "db": {"url": "postgres://db/app", "pool": 10, "ssl": True}, "cache": {"ttl": 300, "prefix": "app:"}}
assert got == want, got
assert list(got) == ["server", "db", "cache"]
print("ok")
PYEOF
