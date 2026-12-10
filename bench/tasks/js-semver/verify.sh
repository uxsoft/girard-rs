#!/usr/bin/env bash
# Run in the task's working directory after the agent finished.
set -o pipefail
node - <<'JSEOF'
const assert = require("assert");
const { compare } = require(process.cwd() + "/semver.js");
const order = ["1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta", "1.0.0-beta.2", "1.0.0-beta.11", "1.0.0-rc.1", "1.0.0", "1.0.1", "1.10.0"];
for (let i = 0; i + 1 < order.length; i++) {
  assert.strictEqual(compare(order[i], order[i + 1]), -1, order[i] + " < " + order[i + 1]);
  assert.strictEqual(compare(order[i + 1], order[i]), 1);
}
assert.strictEqual(compare("1.0.0+build.1", "1.0.0"), 0);
console.log("ok");
JSEOF
