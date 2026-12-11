#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
grep -qx "3.14.2 off" ANSWER.txt || { echo "got: $(cat ANSWER.txt 2>/dev/null)"; exit 1; }
echo ok
