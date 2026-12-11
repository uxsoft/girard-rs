#!/usr/bin/env bash
set -e
python3 - <<'PYEOF'
import random
random.seed(5)
out = ["# Changelog", ""]
versions = []
for major in range(5, 0, -1):
    for minor in range(30, -1, -1):
        for patch in range(3, -1, -1):
            versions.append(f"{major}.{minor}.{patch}")
for v in versions:
    out.append(f"## {v}")
    for _ in range(random.randint(2, 6)):
        out.append(f"- {random.choice(['Fix', 'Improve', 'Add', 'Remove'])} {random.choice(['parser', 'cache', 'CLI output', 'logging', 'paths', 'config loading'])} handling (#{random.randint(100, 9999)})")
    if v == "4.2.0":
        out.append("- `--strict-paths` now defaults to on.")
    if v == "3.14.2":
        out.append("- Add `--strict-paths` flag (off by default) to reject paths outside the workspace.")
    if v == "3.14.1":
        out.append("- Prepare path checks for a future `--strict-paths` flag.")
    out.append("")
open("CHANGELOG.md", "w").write("\n".join(out))
PYEOF
