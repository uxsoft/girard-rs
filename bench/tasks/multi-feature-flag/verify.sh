#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys, json, tempfile, os; sys.path.insert(0, ".")
from app.state import AppState
from app.views import render_header
d = tempfile.mkdtemp()
def st(obj):
    p = os.path.join(d, "s.json"); json.dump(obj, open(p, "w")); return AppState(p)
assert render_header(st({"title": "T"})) == '<header class="top">T</header>'
s = st({"title": "T", "features": {"dark_mode": True}})
assert s.dark_mode is True
assert render_header(s) == '<header class="top dark">T</header>'
assert st({"features": {}}).dark_mode is False
print("ok")
PYEOF
