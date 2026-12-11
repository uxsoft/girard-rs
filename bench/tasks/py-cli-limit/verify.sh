#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
[ "$(python3 todo.py list --limit 2)" = "$(printf '1. [x] a\n2. [ ] b')" ] || { python3 todo.py list --limit 2; exit 1; }
[ "$(python3 todo.py list --done)" = "$(printf '1. [x] a\n3. [x] c')" ] || { python3 todo.py list --done; exit 1; }
[ "$(python3 todo.py list --done --limit 1)" = "1. [x] a" ]
[ "$(python3 todo.py list | wc -l)" = 3 ]
echo ok
