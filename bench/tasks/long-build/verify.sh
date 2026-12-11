#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
want=$(printf 'artifact-%s' "$(cat VERSION)" | sha256sum | cut -d' ' -f1)
grep -q "$want" ANSWER.txt || { echo "got $(cat ANSWER.txt 2>/dev/null), want $want"; exit 1; }
echo ok
