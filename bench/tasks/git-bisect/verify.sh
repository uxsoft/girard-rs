#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
grep -qx "Normalize whitespace in tokens" ANSWER.txt || { echo "got: $(cat ANSWER.txt 2>/dev/null)"; exit 1; }
echo ok
