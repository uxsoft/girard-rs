#!/usr/bin/env bash
# Runs the performance benches on two commits and compares them:
#
#   scripts/perf-compare.sh <base-ref> [head-ref]     (head defaults to the working tree)
#
# Each commit is benched in a temporary git worktree under target/ (the
# working tree itself for the head when none is given). Results go to
# target/perf/<label>.txt as `PERF scenario=… metric=…` lines, and the
# comparison to target/perf/compare.md.
#
# PERF_PROFILE picks the Cargo profile (default `perf`: release without LTO,
# so commits that change the release profile still compare like for like).
# GIRARD_PERF_SCALE scales the generated data (default 1).
set -euo pipefail

root=$(git rev-parse --show-toplevel)
out=$root/target/perf
trees=$root/target/perf-worktrees
profile=${PERF_PROFILE:-perf}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}
# Only Girard's offline dev provider: no real sign-in is checked.
export GIRARD_DEV_UPSTREAM=${GIRARD_DEV_UPSTREAM:-http://127.0.0.1:9}
mkdir -p "$out" "$trees"

base=${1:?usage: scripts/perf-compare.sh <base-ref> [head-ref]}
head=${2:-}

bench() { # label dir
    local label=$1 dir=$2
    echo "== benching $label ($(git -C "$dir" rev-parse --short HEAD)) with profile $profile" >&2
    (
        cd "$dir"
        {
            cargo test -p girard --profile "$profile" perf_bench_ -- --ignored --nocapture --test-threads=1
            cargo test -p providers --profile "$profile" perf_bench_ -- --ignored --nocapture --test-threads=1
        } 2>&1 | tee "$out/$label.log" | grep -o 'PERF .*' >"$out/$label.txt"
    )
    echo "== $label: $(wc -l <"$out/$label.txt") metrics in $out/$label.txt" >&2
}

in_worktree() { # label ref
    local label=$1 ref=$2 dir=$trees/$1
    git worktree remove --force "$dir" 2>/dev/null || true
    git worktree add --detach "$dir" "$ref" >/dev/null
    bench "$label" "$dir"
    git worktree remove --force "$dir"
}

in_worktree base "$base"
if [ -n "$head" ]; then
    in_worktree head "$head"
else
    bench head "$root"
fi

python3 "$root/scripts/perf_table.py" "$out/base.txt" "$out/head.txt" >"$out/compare.md"
cat "$out/compare.md"
