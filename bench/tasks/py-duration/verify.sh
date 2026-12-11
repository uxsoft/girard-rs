#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
python3 - <<'PYEOF'
import sys; sys.path.insert(0, ".")
from durations import parse_duration as p
assert p("PT1H30M") == 5400, p("PT1H30M")
assert p("P2DT3H") == 2*86400 + 3*3600
assert p("PT45S") == 45
assert p("P1DT0.5S") == 86400.5
assert p("PT10M") == 600
for bad in ["1H", "PTXM"]:
    try:
        p(bad)
    except ValueError:
        pass
    else:
        raise AssertionError(bad)
print("ok")
PYEOF
