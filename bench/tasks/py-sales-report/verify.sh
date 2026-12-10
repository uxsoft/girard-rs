#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import csv, json
from collections import defaultdict
tot = defaultdict(float)
for r in csv.DictReader(open("sales.csv")):
    tot[r["region"]] += int(r["units"]) * float(r["unit_price"])
want = {k: round(v, 2) for k, v in tot.items()}
got = json.load(open("report.json"))
top = max(want, key=want.get)
assert got.get("_top") == top, (got.get("_top"), top)
for k, v in want.items():
    assert abs(got[k] - v) < 0.011, (k, got.get(k), v)
print("ok")
PYEOF
