#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
node - <<'JSEOF'
const assert = require("assert");
const { runPool } = require(process.cwd() + "/pool.js");
(async () => {
  let running = 0, peak = 0;
  const mk = (v, ms) => async () => { running++; peak = Math.max(peak, running);
    await new Promise((r) => setTimeout(r, ms)); running--; return v; };
  const r = await runPool([mk(1, 30), mk(2, 5), mk(3, 10), mk(4, 1), mk(5, 5)], 2);
  assert.deepStrictEqual(r, [1, 2, 3, 4, 5]); assert.strictEqual(peak, 2);
  await assert.rejects(runPool([mk(1, 1), async () => { throw new Error("boom"); }], 3), /boom/);
  assert.deepStrictEqual(await runPool([], 3), []);
  console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
JSEOF
