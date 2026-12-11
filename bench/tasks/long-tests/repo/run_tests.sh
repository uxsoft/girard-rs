#!/bin/sh
# Slow integration tests.
for t in tests/test_*.py; do
  echo "== $t"
  sleep 20
  python3 "$t" || exit 1
done
echo "all passed"
