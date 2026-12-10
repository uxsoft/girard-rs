#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
make clean >/dev/null
make test | grep -q "tests passed"
make calc >/dev/null && [ "$(./calc)" = 14 ]
grep -q 'assert(add(2, 3) == 5)' test.c
echo ok
