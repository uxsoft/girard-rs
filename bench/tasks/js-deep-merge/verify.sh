#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
node - <<'JSEOF'
const assert = require("assert");
const { deepMerge } = require(process.cwd() + "/merge.js");
const a = { x: 1, n: { y: [1], z: "a" }, keep: 5 };
const b = { n: { y: [2], w: true }, x: 2, keep: undefined };
const r = deepMerge(a, b);
assert.deepStrictEqual(r, { x: 2, n: { y: [1, 2], z: "a", w: true }, keep: 5 });
assert.deepStrictEqual(a, { x: 1, n: { y: [1], z: "a" }, keep: 5 });
assert.deepStrictEqual(deepMerge({ a: { b: 1 } }, { a: 3 }), { a: 3 });
console.log("ok");
JSEOF
