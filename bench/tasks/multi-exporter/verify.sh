#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
set -e
want=$(printf 'name,note,n\nAnn,"hi, there",1\n"Bo ""B""",ok,2')
got=$(node cli.js csv data.json)
[ "$got" = "$want" ] || { echo "got:"; echo "$got"; exit 1; }
node cli.js json data.json | grep -q '"Ann"'
echo ok
