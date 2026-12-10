#!/usr/bin/env bash
set -e
git init -q . 2>/dev/null
git config user.email bench@girard.test && git config user.name bench
cat > tok.py <<'PYEOF'
def tokens(s):
    return s.split(" ")
PYEOF
cat > check.py <<'PYEOF'
from tok import tokens
assert tokens("a b") == ["a", "b"]
assert tokens("a  b") == ["a", "", "b"]
print("OK")
PYEOF
git add -A && git commit -qm "Add tokenizer"
for i in $(seq 1 25); do
  echo "# note $i" >> NOTES.md
  git add -A && git commit -qm "Update notes ($i)"
  if [ "$i" = 17 ]; then
    printf 'def tokens(s):\n    return s.split()\n' > tok.py
    git add -A && git commit -qm "Normalize whitespace in tokens"
  fi
done
