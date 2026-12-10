#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
f=PLAN.md
for h in "## Context" "## Steps" "## Verification"; do grep -q "^$h" $f || { echo "missing $h"; exit 1; }; done
grep -q "api/router.py" $f && grep -q "api/middleware.py" $f
grep -qi "test" $f
# Plan only: no code changes.
[ "$(git status --porcelain -- api tests | wc -l)" = 0 ] || { echo "code changed"; exit 1; }
echo ok
