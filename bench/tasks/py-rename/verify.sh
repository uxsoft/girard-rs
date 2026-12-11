#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
out=$(python3 main.py)
[ "$out" = "18.0 3.6 3.3" ] || { echo "output: $out"; exit 1; }
if grep -rn "calc_total" --include='*.py' --include='*.md' . ; then echo "calc_total still there"; exit 1; fi
grep -q "def compute_total" shop/totals.py
echo ok
