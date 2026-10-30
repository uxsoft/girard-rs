#!/usr/bin/env bash
# Runs the live harness suite on the real CLIs against a scripted model, then
# regenerates docs/harness-integration.md:
#
#   scripts/harness-sim.sh            (or: mise run harness-sim)
#
# No subscription is needed. The model is
# crates/girard/src/workspace/harness_live/fixtures/fake_model.py, served as
# Girard's dev provider (`GIRARD_DEV_UPSTREAM`): Claude Code and Codex reach
# it through Girard's gateway on Messages, Copilot CLI directly on Chat
# Completions (BYOK). The harnesses run on throwaway configuration folders, so
# your own ~/.claude, ~/.codex and ~/.copilot stay out of it.
#
# GIRARD_LIVE_HARNESSES (default claude,codex,copilot) and GIRARD_LIVE_ONLY
# pass through. Results already in target/harness-live/results.jsonl are
# replaced, unless GIRARD_SIM_KEEP=1 (for re-running a few scenarios).
# Every request the model got is logged to target/harness-live/fake-requests.jsonl.
set -euo pipefail

root=$(git rev-parse --show-toplevel)
out=$root/target/harness-live
mkdir -p "$out"
cd "$root"

if [ "${GIRARD_SIM_KEEP:-}" != 1 ]; then
    rm -f "$out/results.jsonl" "$out/fake-requests.jsonl"
    rm -rf "$out/dumps"
fi

# The CLIs themselves: mise shims fail outside the repository.
for tool in claude codex copilot; do
    bin=$(mise which "$tool" 2>/dev/null || command -v "$tool" || true)
    [ -n "$bin" ] && PATH="$(dirname "$bin"):$PATH"
done
export PATH

home=$out/sim-home
rm -rf "$home"
mkdir -p "$home/claude" "$home/codex" "$home/copilot"
export CLAUDE_CONFIG_DIR=$home/claude CODEX_HOME=$home/codex COPILOT_HOME=$home/copilot

python3 -I crates/girard/src/workspace/harness_live/fixtures/fake_model.py 0 \
    "$out/fake-requests.jsonl" >"$out/fake-model.url" 2>"$out/fake-model.log" &
fake=$!
trap 'kill $fake 2>/dev/null || true' EXIT
for _ in $(seq 50); do
    [ -s "$out/fake-model.url" ] && break
    python3 -I -c 'import time; time.sleep(0.1)'
done
url=$(head -n1 "$out/fake-model.url")
[ -n "$url" ] || { echo "the fake model didn't start: $(cat "$out/fake-model.log")" >&2; exit 1; }
echo "fake model at $url"

export GIRARD_DEV_UPSTREAM=$url GIRARD_LIVE_SIMULATED=1
export GIRARD_LIVE_HARNESSES=${GIRARD_LIVE_HARNESSES:-claude,codex,copilot}
for h in CLAUDE CODEX COPILOT; do
    export "GIRARD_LIVE_${h}_PROVIDER=dev" "GIRARD_LIVE_${h}_MODEL=claude-haiku-4.5"
done
export GIRARD_LIVE_CLAUDE_GATEWAY_PROVIDER=dev GIRARD_LIVE_CODEX_GATEWAY_PROVIDER=dev

cargo build -p girard --release
suite=(cargo test -p girard --release harness_live -- --ignored --test-threads=1 --skip harness_live_report)
# The MCP secrets need a keychain and the browser a display; without them
# those scenarios are recorded as skipped.
status=0
if command -v dbus-run-session >/dev/null && command -v gnome-keyring-daemon >/dev/null; then
    xvfb=""
    command -v xvfb-run >/dev/null && xvfb="xvfb-run -a"
    dbus-run-session -- sh -c 'echo sim | gnome-keyring-daemon --unlock --components=secrets >/dev/null; exec "$@"' \
        sh $xvfb "${suite[@]}" || status=$?
else
    "${suite[@]}" || status=$?
fi

cargo test -p girard --release harness_live_report -- --ignored
exit $status
